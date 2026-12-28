use std::hint::black_box;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use harmonios_runtime::darwin::Process;
use harmonios_runtime::services::bootstrap::BootstrapNamespace;
use harmonios_runtime::services::locationd::{observe_notifyd_ipc, NotifyRoutine};
use harmonios_runtime::services::logd::{self, LogLevel, LogQuery, NativeLogdEngine};
use harmonios_runtime::services::profile::resolve_mach_service;
use harmonios_runtime::services::{
    default_bootstrap, BackBoardHidService, ContainerManagerService, CoreAnimationRenderService,
    MobileGestaltService, NativeCfprefsdEngine, NativeNotifydEngine, NativeTimedEngine,
    RunningBoardService, SystemService,
};
use harmonios_runtime::xpc::{
    XpcReplyBuilder, XPC_MAGIC, XPC_TYPE_ARRAY, XPC_TYPE_DICTIONARY, XPC_TYPE_INT64,
    XPC_TYPE_STRING, XPC_VERSION,
};

fn bench<F: FnMut()>(name: &str, iters: u64, mut f: F) {
    // Warmup
    let warmup = (iters / 20).clamp(10, 5_000);
    for _ in 0..warmup {
        f();
    }
    // Measure 3 runs, take median to reduce host jitter
    let mut samples = [Duration::ZERO; 3];
    for slot in &mut samples {
        let t0 = Instant::now();
        for _ in 0..iters {
            f();
        }
        *slot = t0.elapsed();
    }
    samples.sort();
    let elapsed = samples[1];
    let ns_per_op = elapsed.as_secs_f64() * 1e9 / (iters as f64);
    let ops_per_sec = (iters as f64) / elapsed.as_secs_f64();
    println!(
        "{name:<40} {:>10.1} ns/op   {:>12.0} ops/s  (iters={iters})",
        ns_per_op, ops_per_sec
    );
}

fn push_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn push_u64(out: &mut Vec<u8>, v: u64) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn push_key(out: &mut Vec<u8>, key: &[u8]) {
    out.extend_from_slice(key);
    out.push(0);
    while out.len() % 4 != 0 {
        out.push(0);
    }
}

fn push_string_val(out: &mut Vec<u8>, s: &str) {
    let bytes = s.as_bytes();
    push_u32(out, XPC_TYPE_STRING);
    push_u32(out, (bytes.len() + 1) as u32);
    out.extend_from_slice(bytes);
    out.push(0);
    while out.len() % 4 != 0 {
        out.push(0);
    }
}

fn build_cfprefsd_read_req(domain: &str) -> Vec<u8> {
    let mut buf = [0u8; 512];
    let mut b = XpcReplyBuilder::new_simple(&mut buf, 0).unwrap();
    b.put_int64(b"CFPreferencesOperation", 1).unwrap();
    b.put_string(b"CFPreferencesDomain", domain.as_bytes())
        .unwrap();
    b.put_string(b"CFPreferencesUser", b"mobile").unwrap();
    b.put_string(b"CFPreferencesHostName", b"kCFPreferencesAnyHost")
        .unwrap();
    let len = b.finish().unwrap();
    buf[24..len].to_vec()
}

fn build_cfprefsd_write_req(domain: &str, key: &str, val: &str) -> Vec<u8> {
    let mut buf = [0u8; 512];
    let mut b = XpcReplyBuilder::new_simple(&mut buf, 0).unwrap();
    b.put_int64(b"CFPreferencesOperation", 2).unwrap();
    b.put_string(b"CFPreferencesDomain", domain.as_bytes())
        .unwrap();
    b.put_string(b"CFPreferencesUser", b"mobile").unwrap();
    b.put_string(b"CFPreferencesKey", key.as_bytes()).unwrap();
    b.put_string(b"CFPreferencesValue", val.as_bytes()).unwrap();
    let len = b.finish().unwrap();
    buf[24..len].to_vec()
}

fn build_cfprefsd_batch_req(domains: &[&str]) -> Vec<u8> {
    let mut out = Vec::with_capacity(1024);
    push_u32(&mut out, XPC_MAGIC);
    push_u32(&mut out, XPC_VERSION);
    push_u32(&mut out, XPC_TYPE_DICTIONARY);
    let outer_len_pos = out.len();
    push_u32(&mut out, 0);
    let outer_start = out.len();
    push_u32(&mut out, 2);
    push_key(&mut out, b"CFPreferencesOperation");
    push_u32(&mut out, XPC_TYPE_INT64);
    push_u64(&mut out, 5);
    push_key(&mut out, b"CFPreferencesMessages");
    push_u32(&mut out, XPC_TYPE_ARRAY);
    let arr_len_pos = out.len();
    push_u32(&mut out, 0);
    let arr_start = out.len();
    push_u32(&mut out, domains.len() as u32);
    for domain in domains {
        push_u32(&mut out, XPC_TYPE_DICTIONARY);
        let sub_len_pos = out.len();
        push_u32(&mut out, 0);
        let sub_start = out.len();
        push_u32(&mut out, 3);
        push_key(&mut out, b"CFPreferencesOperation");
        push_u32(&mut out, XPC_TYPE_INT64);
        push_u64(&mut out, 1);
        push_key(&mut out, b"CFPreferencesDomain");
        push_string_val(&mut out, domain);
        push_key(&mut out, b"CFPreferencesUser");
        push_string_val(&mut out, "mobile");
        let sub_len = (out.len() - sub_start) as u32;
        out[sub_len_pos..sub_len_pos + 4].copy_from_slice(&sub_len.to_le_bytes());
    }
    let arr_len = (out.len() - arr_start) as u32;
    out[arr_len_pos..arr_len_pos + 4].copy_from_slice(&arr_len.to_le_bytes());
    let outer_len = (out.len() - outer_start) as u32;
    out[outer_len_pos..outer_len_pos + 4].copy_from_slice(&outer_len.to_le_bytes());
    out
}

fn build_mig_cstring_req(id: u32, reply_port: u32, name: &str, extra_words: &[u32]) -> Vec<u8> {
    const NDR: [u8; 8] = [0, 0, 0, 0, 1, 0, 0, 0];
    let mut name_bytes = name.as_bytes().to_vec();
    name_bytes.push(0);
    let cnt = name_bytes.len() as u32;
    while name_bytes.len() % 4 != 0 {
        name_bytes.push(0);
    }
    let total = 32 + 8 + name_bytes.len() + extra_words.len() * 4;
    let mut buf = vec![0u8; total];
    let bits: u32 = if reply_port != 0 { 0x1513 } else { 0x0013 };
    buf[0..4].copy_from_slice(&bits.to_le_bytes());
    buf[4..8].copy_from_slice(&(total as u32).to_le_bytes());
    buf[12..16].copy_from_slice(&reply_port.to_le_bytes());
    buf[20..24].copy_from_slice(&id.to_le_bytes());
    buf[24..32].copy_from_slice(&NDR);
    buf[32..36].copy_from_slice(&0u32.to_le_bytes());
    buf[36..40].copy_from_slice(&cnt.to_le_bytes());
    buf[40..40 + name_bytes.len()].copy_from_slice(&name_bytes);
    let mut off = 40 + name_bytes.len();
    for &w in extra_words {
        buf[off..off + 4].copy_from_slice(&w.to_le_bytes());
        off += 4;
    }
    buf
}

fn build_timed_cmd(cmd: &str) -> Vec<u8> {
    let mut buf = [0u8; 256];
    let mut b = XpcReplyBuilder::new_simple(&mut buf, 0).unwrap();
    b.put_string(b"TMCommand", cmd.as_bytes()).unwrap();
    let len = b.finish().unwrap();
    buf[24..len].to_vec()
}

fn main() {
    println!("=== Harmonios Rust Services Benchmark ===");

    // ------------------------------------------------------------------------
    // 1. cfprefsd
    // ------------------------------------------------------------------------
    let tmp_root: PathBuf =
        std::env::temp_dir().join(format!("hm_bench_cfprefsd_{}", std::process::id()));
    let prefs_dir = tmp_root.join("private/var/mobile/Library/Preferences");
    let _ = std::fs::create_dir_all(&prefs_dir);

    // Small plist (10 keys)
    let mut small_dict = plist::Dictionary::new();
    for i in 0..10 {
        small_dict.insert(
            format!("PrefKey{i}"),
            plist::Value::String(format!("PrefValue_{i}")),
        );
    }
    plist::to_file_binary(prefs_dir.join("com.apple.bench.small.plist"), &small_dict).unwrap();

    // Large plist (100 keys, realistic SpringBoard/UIKit domain)
    let mut large_dict = plist::Dictionary::new();
    for i in 0..100 {
        large_dict.insert(
            format!("SBPreferenceKeyNumber_{i:03}"),
            if i % 3 == 0 {
                plist::Value::Boolean(i % 2 == 0)
            } else if i % 3 == 1 {
                plist::Value::Integer((i as i64 * 17).into())
            } else {
                plist::Value::String(format!("com.apple.springboard.value.{i:03}"))
            },
        );
    }
    plist::to_file_binary(prefs_dir.join("com.apple.bench.large.plist"), &large_dict).unwrap();

    let cfprefsd = NativeCfprefsdEngine::with_root(tmp_root.clone());
    let req_small = build_cfprefsd_read_req("com.apple.bench.small");
    let req_large = build_cfprefsd_read_req("com.apple.bench.large");
    let req_batch = build_cfprefsd_batch_req(&[
        "com.apple.bench.small",
        "com.apple.bench.large",
        "com.apple.bench.small",
        "com.apple.bench.large",
        "com.apple.bench.small",
        "com.apple.bench.large",
        "com.apple.bench.small",
        "com.apple.bench.large",
        "com.apple.bench.small",
        "com.apple.bench.large",
    ]);
    let req_write = build_cfprefsd_write_req("com.apple.bench.write", "Counter", "42");

    // Prime cache
    assert!(cfprefsd.handle_message(Some(&req_small), 0x103).is_some());
    assert!(cfprefsd.handle_message(Some(&req_large), 0x103).is_some());

    bench("cfprefsd/read_hit_small", 20_000, || {
        black_box(cfprefsd.handle_message(black_box(Some(&req_small)), 0x103));
    });
    bench("cfprefsd/read_hit_large_100k", 5_000, || {
        black_box(cfprefsd.handle_message(black_box(Some(&req_large)), 0x103));
    });
    bench("cfprefsd/batch_op5_10", 2_000, || {
        black_box(cfprefsd.handle_message(black_box(Some(&req_batch)), 0x103));
    });
    bench("cfprefsd/write_single", 500, || {
        black_box(cfprefsd.handle_message(black_box(Some(&req_write)), 0x103));
    });

    // ------------------------------------------------------------------------
    // 2. containermanager
    // ------------------------------------------------------------------------
    let cm = ContainerManagerService::default();
    let proc_cm = Process::new(100, 1, 100);
    let mut cm_req39_buf = [0u8; 512];
    let cm_req39_len = {
        let mut b = XpcReplyBuilder::new_simple(&mut cm_req39_buf, 0).unwrap();
        b.put_uint64(b"Command", 39).unwrap();
        b.put_uint64(b"ContainerClass", 7).unwrap();
        b.put_string(b"Identifier", b"group.com.apple.safari.bench")
            .unwrap();
        b.finish().unwrap()
    };
    let cm_req39 = &cm_req39_buf[24..cm_req39_len];

    let mut cm_req1_buf = [0u8; 512];
    let cm_req1_len = {
        let mut b = XpcReplyBuilder::new_simple(&mut cm_req1_buf, 0).unwrap();
        b.put_uint64(b"Command", 1).unwrap();
        b.put_uint64(b"ContainerClass", 2).unwrap();
        b.put_string(b"Identifier", b"com.apple.mobilesafari")
            .unwrap();
        b.finish().unwrap()
    };
    let cm_req1 = &cm_req1_buf[24..cm_req1_len];

    bench("containermanager/cmd39_query_group", 50_000, || {
        black_box(cm.handle_in_process_xpc(black_box(cm_req39), 0x203, 0x4000_0000, &proc_cm));
    });
    bench("containermanager/cmd1_lookup_app", 50_000, || {
        black_box(cm.handle_in_process_xpc(black_box(cm_req1), 0x203, 0x1000_0000, &proc_cm));
    });

    // ------------------------------------------------------------------------
    // 3. notification_center (NativeNotifydEngine)
    // ------------------------------------------------------------------------
    let notifyd = NativeNotifydEngine::new();
    let proc_pub = Process::new(50, 1, 50);
    let mut sub_procs = Vec::new();
    for i in 0..16u32 {
        let p = Process::new(200 + i, 1, (200 + i).into());
        let rp = 0x103u32;
        let mut gen_req = vec![0u8; 24];
        gen_req[0..4].copy_from_slice(&0x1513u32.to_le_bytes());
        gen_req[4..8].copy_from_slice(&24u32.to_le_bytes());
        gen_req[12..16].copy_from_slice(&rp.to_le_bytes());
        gen_req[20..24].copy_from_slice(&1025u32.to_le_bytes());
        let _ = notifyd.handle_mig(&p, &gen_req);

        // All 16 subscribe to com.bench.fanout16
        let reg16 = build_mig_cstring_req(1026, 0, "com.bench.fanout16", &[100 + i]);
        let _ = notifyd.handle_mig(&p, &reg16);
        if i == 0 {
            let reg1 = build_mig_cstring_req(1026, 0, "com.bench.single", &[1]);
            let _ = notifyd.handle_mig(&p, &reg1);
        }
        sub_procs.push(p);
    }

    // Register check token for ROUTINE_CHECK and ROUTINE_GET_STATE_2
    let check_rp = 0x203u32;
    let reg_chk = build_mig_cstring_req(1012, check_rp, "com.bench.state", &[77]);
    let chk_reply = notifyd.handle_mig(&sub_procs[0], &reg_chk).reply.unwrap();
    let state_nid = u64::from_le_bytes(chk_reply[44..52].try_into().unwrap());

    let post_unsub = build_mig_cstring_req(1010, 0, "com.bench.nobody.listens", &[]);
    let post_1sub = build_mig_cstring_req(1010, 0, "com.bench.single", &[]);
    let post_16sub = build_mig_cstring_req(1010, 0, "com.bench.fanout16", &[]);

    let mut get_state2_req = vec![0u8; 40];
    get_state2_req[0..4].copy_from_slice(&0x1513u32.to_le_bytes());
    get_state2_req[4..8].copy_from_slice(&40u32.to_le_bytes());
    get_state2_req[12..16].copy_from_slice(&check_rp.to_le_bytes());
    get_state2_req[20..24].copy_from_slice(&1017u32.to_le_bytes());
    get_state2_req[24..32].copy_from_slice(&[0, 0, 0, 0, 1, 0, 0, 0]);
    get_state2_req[32..40].copy_from_slice(&state_nid.to_le_bytes());

    let mut check_req = vec![0u8; 36];
    check_req[0..4].copy_from_slice(&0x1513u32.to_le_bytes());
    check_req[4..8].copy_from_slice(&36u32.to_le_bytes());
    check_req[12..16].copy_from_slice(&check_rp.to_le_bytes());
    check_req[20..24].copy_from_slice(&1002u32.to_le_bytes());
    check_req[24..32].copy_from_slice(&[0, 0, 0, 0, 1, 0, 0, 0]);
    check_req[32..36].copy_from_slice(&77u32.to_le_bytes());

    let reg_temp = build_mig_cstring_req(1026, 0, "com.bench.temp", &[999]);
    let mut cancel_temp = vec![0u8; 36];
    cancel_temp[0..4].copy_from_slice(&0x0013u32.to_le_bytes());
    cancel_temp[4..8].copy_from_slice(&36u32.to_le_bytes());
    cancel_temp[20..24].copy_from_slice(&1016u32.to_le_bytes());
    cancel_temp[24..32].copy_from_slice(&[0, 0, 0, 0, 1, 0, 0, 0]);
    cancel_temp[32..36].copy_from_slice(&999u32.to_le_bytes());

    bench("notifyd/post4_unsubscribed", 200_000, || {
        black_box(notifyd.handle_mig(&proc_pub, black_box(&post_unsub)));
    });
    bench("notifyd/post4_1sub", 100_000, || {
        black_box(notifyd.handle_mig(&proc_pub, black_box(&post_1sub)));
    });
    bench("notifyd/post4_16subs", 50_000, || {
        black_box(notifyd.handle_mig(&proc_pub, black_box(&post_16sub)));
    });
    bench("notifyd/get_state_2", 200_000, || {
        black_box(notifyd.handle_mig(&proc_pub, black_box(&get_state2_req)));
    });
    bench("notifyd/check_token", 200_000, || {
        black_box(notifyd.handle_mig(&sub_procs[0], black_box(&check_req)));
    });
    bench("notifyd/register_and_cancel", 50_000, || {
        black_box(notifyd.handle_mig(&sub_procs[0], black_box(&reg_temp)));
        black_box(notifyd.handle_mig(&sub_procs[0], black_box(&cancel_temp)));
    });

    // ------------------------------------------------------------------------
    // 4. logd
    // ------------------------------------------------------------------------
    let logd_eng = NativeLogdEngine::new();
    bench("logd/xpc_async_drop", 1_000_000, || {
        black_box(logd_eng.handle_message(None, 0));
    });
    bench("logd/xpc_sync_reply", 200_000, || {
        black_box(logd_eng.handle_message(None, 0x303));
    });
    bench("logd/mig_firehose_reclaim", 500_000, || {
        black_box(logd_eng.handle_message_with_id(None, 0x2d51, 0x303));
    });
    logd::clear();
    bench("logd/record_ascii", 100_000, || {
        logd::record(
            26,
            LogLevel::Info,
            "/System/Library/CoreServices/SpringBoard.app/SpringBoard",
            "com.apple.SpringBoard",
            "Scene layout updated for main display 1398x2034 scale=3.0",
        );
    });
    // Ensure ring buffer is full (4096 entries) before benchmarking query
    let q = LogQuery {
        process: Some("springboard"),
        contains: Some("1398x2034"),
        limit: 50,
        ..Default::default()
    };
    bench("logd/query_4096_filtered", 1_000, || {
        black_box(logd::query(black_box(&q), None));
    });

    // ------------------------------------------------------------------------
    // 5. timed
    // ------------------------------------------------------------------------
    let timed = NativeTimedEngine::new();
    let timed_ref = build_timed_cmd("TMGetReferenceTime");
    let timed_tz = build_timed_cmd("TMGetTimeZone");
    let timed_auto = build_timed_cmd("TMIsAutomaticTimeEnabled");
    bench("timed/get_reference_time", 200_000, || {
        black_box(timed.handle_message(black_box(Some(&timed_ref)), 0x403));
    });
    bench("timed/get_timezone", 20_000, || {
        black_box(timed.handle_message(black_box(Some(&timed_tz)), 0x403));
    });
    bench("timed/is_auto_time", 200_000, || {
        black_box(timed.handle_message(black_box(Some(&timed_auto)), 0x403));
    });

    // ------------------------------------------------------------------------
    // 6. locationd
    // ------------------------------------------------------------------------
    let loc_other = build_mig_cstring_req(1010, 0, "com.apple.some.unrelated.event", &[]);
    let loc_boot = build_mig_cstring_req(1010, 0, "com.apple.springboard.finishedstartup", &[]);
    bench("locationd/observe_post4_other", 500_000, || {
        observe_notifyd_ipc(NotifyRoutine::Post4, 0, 54, 0x1a03, black_box(&loc_other));
    });
    bench("locationd/observe_post4_boot", 500_000, || {
        observe_notifyd_ipc(NotifyRoutine::Post4, 0, 54, 0x1a03, black_box(&loc_boot));
    });

    // ------------------------------------------------------------------------
    // 7. core_animation
    // ------------------------------------------------------------------------
    let ca = CoreAnimationRenderService::default();
    let mut proc_ca = Process::new(77, 1, 77);
    unsafe {
        harmonios_runtime::darwin::hm_process_set_display(&mut proc_ca, 1398, 2034, 3.0, 3.0);
        harmonios_runtime::darwin::hm_process_set_display_refresh_rate(&mut proc_ca, 60);
    }
    let ca_port = ca.bootstrap_port(&proc_ca).unwrap();
    let mut ca_info_req = [0u8; 36];
    ca_info_req[0..4].copy_from_slice(&0x1513u32.to_le_bytes());
    ca_info_req[4..8].copy_from_slice(&36u32.to_le_bytes());
    ca_info_req[12..16].copy_from_slice(&0x503u32.to_le_bytes());
    ca_info_req[20..24].copy_from_slice(&0x9d28u32.to_le_bytes());
    ca_info_req[32..36].copy_from_slice(&1u32.to_le_bytes());
    let mut ca_reply_buf = [0u8; 1024];
    bench("core_animation/get_display_info", 200_000, || {
        black_box(ca.handle_mach(
            black_box(&ca_info_req),
            ca_port,
            &proc_ca,
            &mut ca_reply_buf,
        ));
    });

    // ------------------------------------------------------------------------
    // 8. profile
    // ------------------------------------------------------------------------
    bench("profile/resolve_mach_hit", 200_000, || {
        black_box(resolve_mach_service(black_box("com.apple.cfprefsd.daemon")));
    });
    bench("profile/resolve_mach_miss", 200_000, || {
        black_box(resolve_mach_service(black_box(
            "com.apple.SpringBoard.services",
        )));
    });

    // ------------------------------------------------------------------------
    // 9. bootstrap
    // ------------------------------------------------------------------------
    let bs: BootstrapNamespace = default_bootstrap();
    bench("bootstrap/get_service_by_name", 200_000, || {
        black_box(bs.get_service_by_name(black_box("com.apple.cfprefsd.daemon")));
    });
    bench("bootstrap/is_registered", 200_000, || {
        black_box(bs.is_registered(black_box("com.apple.CARenderServer")));
    });

    // ------------------------------------------------------------------------
    // 10. mobilegestalt, runningboard, backboard_hid
    // ------------------------------------------------------------------------
    let mg = MobileGestaltService::default();
    let mut mg_req_buf = [0u8; 256];
    let mg_req_len = {
        let mut b = XpcReplyBuilder::new_simple(&mut mg_req_buf, 0).unwrap();
        b.put_string(b"MsgType", b"Query").unwrap();
        b.finish().unwrap()
    };
    let mg_req = &mg_req_buf[24..mg_req_len];
    let mut mg_reply = [0u8; 512];
    bench("mobilegestalt/can_handle_and_reply", 200_000, || {
        if mg.can_handle_xpc(black_box(mg_req), 0x77, &proc_cm, &[0x77]) {
            black_box(mg.handle_xpc(black_box(mg_req), 0x503, 0x77, &proc_cm, &mut mg_reply));
        }
    });

    let rb = RunningBoardService;
    let mut rb_req_buf = [0u8; 256];
    let rb_req_len = {
        let mut b = XpcReplyBuilder::new_simple(&mut rb_req_buf, 0).unwrap();
        b.put_string(b"rbs_selector", b"acquireAssertion:error:")
            .unwrap();
        b.put_int64(b"rbs_argument_0", 1).unwrap();
        b.finish().unwrap()
    };
    let rb_req = &rb_req_buf[24..rb_req_len];
    let mut rb_reply = [0u8; 512];
    bench("runningboard/can_handle_and_reply", 200_000, || {
        if rb.can_handle_xpc(black_box(rb_req), 0x88, &proc_cm, &[0x88]) {
            black_box(rb.handle_xpc(black_box(rb_req), 0x503, 0x88, &proc_cm, &mut rb_reply));
        }
    });

    let hid = BackBoardHidService;
    let mut hid_reply = [0u8; 512];
    bench("backboard_hid/handle_xpc", 200_000, || {
        black_box(hid.handle_xpc(b"", 0x503, 0x99, &proc_cm, &mut hid_reply));
    });

    let _ = std::fs::remove_dir_all(&tmp_root);
}
