#import <UIKit/UIKit.h>
#import <XCTest/XCTest.h>
#import <CoreText/CoreText.h>
#import <Metal/Metal.h>
#import <Security/Security.h>
#import <CommonCrypto/CommonDigest.h>
#import <os/log.h>
#import <notify.h>
#import <sqlite3.h>
#import <pthread.h>
#import <sys/socket.h>
#import <netinet/in.h>
#import <arpa/inet.h>
#import <unistd.h>
#import <mach/mach_time.h>

static NSMutableArray<NSString *> *gReportLines = nil;
static NSUInteger gPassed = 0;
static NSUInteger gFailed = 0;
static NSUInteger gCurrentIssues = 0;

static double HMNowMs(void) {
    return CFAbsoluteTimeGetCurrent() * 1000.0;
}

/// Base XCTestCase that records XCTAssert* issues directly without requiring
/// Apple's `com.apple.testmanagerd` daemon (unavailable outside Xcode).
@interface HMLightweightXCTestCase : XCTestCase
@end

@implementation HMLightweightXCTestCase
- (void)recordIssue:(XCTIssue *)issue {
    gCurrentIssues++;
    NSString *line = [NSString stringWithFormat:@"  ISSUE: %@", issue.compactDescription];
    [gReportLines addObject:line];
    fprintf(stderr, "[XCTEST] %s\n", line.UTF8String);
    fflush(stderr);
}
@end

@interface HarmoniosSystemTests : HMLightweightXCTestCase
@end

@implementation HarmoniosSystemTests

- (void)test01_FoundationAndLocale {
    NSLocale *loc = [NSLocale currentLocale];
    XCTAssertNotNil(loc);
    XCTAssertTrue(loc.localeIdentifier.length > 0, @"localeIdentifier should be non-empty");
    NSArray<NSString *> *langs = [NSLocale preferredLanguages];
    XCTAssertTrue(langs.count > 0, @"preferredLanguages should be non-empty");
    NSDate *now = [NSDate date];
    XCTAssertGreaterThan(now.timeIntervalSince1970, 1700000000.0, @"system clock should be sane (timed)");
    NSTimeZone *tz = [NSTimeZone localTimeZone];
    XCTAssertNotNil(tz);
    NSString *info = [NSString stringWithFormat:@"  INFO locale=%@ langs=%@ tz=%@",
                      loc.localeIdentifier, [langs componentsJoinedByString:@","], tz.name];
    [gReportLines addObject:info];
}

- (void)test02_CFPreferencesAndNSUserDefaults {
    NSUserDefaults *ud = [NSUserDefaults standardUserDefaults];
    NSString *keyStr = @"hm_xctest_str";
    NSString *keyInt = @"hm_xctest_int";
    NSString *keyArr = @"hm_xctest_arr";
    [ud setObject:@"果易通_cfprefsd_ok" forKey:keyStr];
    [ud setInteger:42123 forKey:keyInt];
    [ud setObject:@[@"alpha", @"beta", @3] forKey:keyArr];
    [ud synchronize];

    XCTAssertEqualObjects([ud stringForKey:keyStr], @"果易通_cfprefsd_ok");
    XCTAssertEqual([ud integerForKey:keyInt], 42123);
    NSArray *arr = [ud arrayForKey:keyArr];
    XCTAssertEqual(arr.count, (NSUInteger)3);
    XCTAssertEqualObjects(arr[1], @"beta");

    CFTypeRef cfVal = CFPreferencesCopyAppValue((__bridge CFStringRef)keyStr, kCFPreferencesCurrentApplication);
    XCTAssertTrue(cfVal != NULL, @"CFPreferencesCopyAppValue should return written value");
    if (cfVal) {
        XCTAssertEqualObjects((__bridge NSString *)cfVal, @"果易通_cfprefsd_ok");
        CFRelease(cfVal);
    }

    [ud removeObjectForKey:keyStr];
    [ud removeObjectForKey:keyInt];
    [ud removeObjectForKey:keyArr];
    [ud synchronize];
    XCTAssertNil([ud objectForKey:keyStr]);
}

- (void)test03_NotifydRegisterPostAndState {
    const char *name = "fun.oboard.harmonios.xctest.notify";
    int token = -1;
    uint32_t st = notify_register_check(name, &token);
    XCTAssertEqual(st, (uint32_t)NOTIFY_STATUS_OK, @"notify_register_check failed: %u", st);
    XCTAssertNotEqual(token, -1);

    uint64_t expected = 0x123456789ABCDEF0ULL;
    st = notify_set_state(token, expected);
    XCTAssertEqual(st, (uint32_t)NOTIFY_STATUS_OK);

    st = notify_post(name);
    XCTAssertEqual(st, (uint32_t)NOTIFY_STATUS_OK);

    int check = 0;
    st = notify_check(token, &check);
    XCTAssertEqual(st, (uint32_t)NOTIFY_STATUS_OK);
    XCTAssertEqual(check, 1, @"notify_check should observe post");

    uint64_t got = 0;
    st = notify_get_state(token, &got);
    XCTAssertEqual(st, (uint32_t)NOTIFY_STATUS_OK);
    XCTAssertEqual(got, expected);

    XCTAssertEqual(notify_cancel(token), (uint32_t)NOTIFY_STATUS_OK);
}

- (void)test04_OsLogAndNSLog {
    os_log_t log = os_log_create("fun.oboard.harmonios.xctest", "system");
    XCTAssertTrue(log != NULL);
    for (int i = 0; i < 16; i++) {
        os_log_info(log, "harmonios xctest logd burst #%d", i);
    }
    os_log_error(log, "harmonios xctest error channel probe");
    NSLog(@"[HMXCTest] NSLog probe ok");
}

- (void)test05_ContainerAndFileManager {
    NSFileManager *fm = [NSFileManager defaultManager];
    NSString *home = NSHomeDirectory();
    XCTAssertTrue(home.length > 1, @"NSHomeDirectory should be valid");
    NSArray<NSString *> *docs = NSSearchPathForDirectoriesInDomains(NSDocumentDirectory, NSUserDomainMask, YES);
    XCTAssertTrue(docs.count > 0);
    NSString *docDir = docs.firstObject;
    NSError *err = nil;
    XCTAssertTrue([fm createDirectoryAtPath:docDir withIntermediateDirectories:YES attributes:nil error:&err], @"mkdir failed: %@", err);

    NSString *fileA = [docDir stringByAppendingPathComponent:@"xctest_a.txt"];
    NSString *fileB = [docDir stringByAppendingPathComponent:@"xctest_b.txt"];
    [fm removeItemAtPath:fileA error:nil];
    [fm removeItemAtPath:fileB error:nil];

    NSString *payload = @"Harmonios container IO check 1234567890";
    XCTAssertTrue([payload writeToFile:fileA atomically:YES encoding:NSUTF8StringEncoding error:&err], @"write failed: %@", err);
    XCTAssertTrue([fm moveItemAtPath:fileA toPath:fileB error:&err], @"move failed: %@", err);
    NSString *readBack = [NSString stringWithContentsOfFile:fileB encoding:NSUTF8StringEncoding error:&err];
    XCTAssertEqualObjects(readBack, payload);
    XCTAssertTrue([fm removeItemAtPath:fileB error:&err]);
}

- (void)test06_RootfsErofsSystemResources {
    NSFileManager *fm = [NSFileManager defaultManager];
    NSDictionary *sysVer = [NSDictionary dictionaryWithContentsOfFile:@"/System/Library/CoreServices/SystemVersion.plist"];
    XCTAssertNotNil(sysVer, @"SystemVersion.plist should load");
    XCTAssertNotNil(sysVer[@"ProductVersion"]);

    NSDictionary *cfInfo = [NSDictionary dictionaryWithContentsOfFile:@"/System/Library/Frameworks/CoreFoundation.framework/Info.plist"];
    XCTAssertNotNil(cfInfo, @"CoreFoundation Info.plist should load from EROFS");

    NSDictionary *artInfo = [NSDictionary dictionaryWithContentsOfFile:@"/System/Library/PrivateFrameworks/UIKitCore.framework/Artwork.bundle/Info.plist"];
    XCTAssertNotNil(artInfo, @"UIKitCore Artwork.bundle Info.plist should load");

    XCTAssertTrue([fm fileExistsAtPath:@"/private/etc/master.passwd"], @"/private/etc/master.passwd should exist");
    NSString *info = [NSString stringWithFormat:@"  INFO iOS=%@ (%@)", sysVer[@"ProductVersion"], sysVer[@"ProductBuildVersion"]];
    [gReportLines addObject:info];
}

- (void)test07_GrandCentralDispatchAndThreads {
    dispatch_group_t grp = dispatch_group_create();
    __block int32_t counter = 0;
    dispatch_queue_t q = dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0);
    for (int i = 0; i < 8; i++) {
        dispatch_group_async(grp, q, ^{
            __sync_fetch_and_add(&counter, 1);
        });
    }
    long waited = dispatch_group_wait(grp, dispatch_time(DISPATCH_TIME_NOW, (int64_t)(5 * NSEC_PER_SEC)));
    XCTAssertEqual(waited, 0L, @"dispatch_group_wait timed out");
    XCTAssertEqual(counter, 8);

    dispatch_semaphore_t sem = dispatch_semaphore_create(0);
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(30 * NSEC_PER_MSEC)), q, ^{
        dispatch_semaphore_signal(sem);
    });
    XCTAssertEqual(dispatch_semaphore_wait(sem, dispatch_time(DISPATCH_TIME_NOW, (int64_t)(2 * NSEC_PER_SEC))), 0L);
}

- (void)test08_SQLite3Database {
    sqlite3 *db = NULL;
    XCTAssertEqual(sqlite3_open(":memory:", &db), SQLITE_OK);
    XCTAssertTrue(db != NULL);
    char *errMsg = NULL;
    XCTAssertEqual(sqlite3_exec(db, "CREATE TABLE kv (k TEXT PRIMARY KEY, v INT); INSERT INTO kv VALUES ('a', 10), ('b', 32);", NULL, NULL, &errMsg), SQLITE_OK);
    sqlite3_stmt *stmt = NULL;
    XCTAssertEqual(sqlite3_prepare_v2(db, "SELECT SUM(v) FROM kv;", -1, &stmt, NULL), SQLITE_OK);
    XCTAssertEqual(sqlite3_step(stmt), SQLITE_ROW);
    XCTAssertEqual(sqlite3_column_int(stmt, 0), 42);
    sqlite3_finalize(stmt);
    sqlite3_close(db);
}

- (void)test09_SecurityCryptoAndKeychain {
    uint8_t rnd[32] = {0};
    XCTAssertEqual(SecRandomCopyBytes(kSecRandomDefault, sizeof(rnd), rnd), errSecSuccess);
    uint8_t zero[32] = {0};
    XCTAssertNotEqual(memcmp(rnd, zero, sizeof(rnd)), 0);

    const char *msg = "harmonios";
    uint8_t digest[CC_SHA256_DIGEST_LENGTH] = {0};
    CC_SHA256(msg, (CC_LONG)strlen(msg), digest);
    XCTAssertNotEqual(digest[0] | digest[1] | digest[2], 0);

    NSDictionary *query = @{
        (__bridge id)kSecClass: (__bridge id)kSecClassGenericPassword,
        (__bridge id)kSecAttrService: @"fun.oboard.harmonios.xctest",
        (__bridge id)kSecAttrAccount: @"probe_key",
    };
    SecItemDelete((__bridge CFDictionaryRef)query);
    NSMutableDictionary *add = [query mutableCopy];
    add[(__bridge id)kSecValueData] = [@"secret_42" dataUsingEncoding:NSUTF8StringEncoding];
    OSStatus addSt = SecItemAdd((__bridge CFDictionaryRef)add, NULL);
    XCTAssertEqual(addSt, errSecSuccess, @"SecItemAdd failed: %d", (int)addSt);

    NSMutableDictionary *fetch = [query mutableCopy];
    fetch[(__bridge id)kSecReturnData] = @YES;
    CFTypeRef result = NULL;
    OSStatus fetchSt = SecItemCopyMatching((__bridge CFDictionaryRef)fetch, &result);
    XCTAssertEqual(fetchSt, errSecSuccess, @"SecItemCopyMatching failed: %d", (int)fetchSt);
    if (result) {
        NSString *val = [[NSString alloc] initWithData:(__bridge NSData *)result encoding:NSUTF8StringEncoding];
        XCTAssertEqualObjects(val, @"secret_42");
        CFRelease(result);
    }
    SecItemDelete((__bridge CFDictionaryRef)query);
}

- (void)test10_CoreGraphicsAndCoreText {
    size_t w = 128, h = 64;
    NSMutableData *pixels = [NSMutableData dataWithLength:w * h * 4];
    CGColorSpaceRef cs = CGColorSpaceCreateDeviceRGB();
    CGContextRef ctx = CGBitmapContextCreate(pixels.mutableBytes, w, h, 8, w * 4, cs,
                                             kCGImageAlphaPremultipliedLast | kCGBitmapByteOrder32Big);
    XCTAssertTrue(ctx != NULL);
    CGContextSetRGBFillColor(ctx, 1.0, 1.0, 1.0, 1.0);
    CGContextFillRect(ctx, CGRectMake(0, 0, w, h));

    CTFontRef font = CTFontCreateWithName(CFSTR("Helvetica"), 18.0, NULL);
    NSDictionary *attrs = @{
        (__bridge id)kCTFontAttributeName: (__bridge id)font,
        (__bridge id)kCTForegroundColorFromContextAttributeName: @NO,
    };
    NSAttributedString *astr = [[NSAttributedString alloc] initWithString:@"果易通 Hello" attributes:attrs];
    CTLineRef line = CTLineCreateWithAttributedString((__bridge CFAttributedStringRef)astr);
    CGContextSetTextPosition(ctx, 8, 22);
    CTLineDraw(line, ctx);
    CFRelease(line);
    CFRelease(font);
    CGContextRelease(ctx);
    CGColorSpaceRelease(cs);

    const uint8_t *bytes = (const uint8_t *)pixels.bytes;
    NSUInteger nonWhite = 0;
    for (size_t i = 0; i < w * h * 4; i += 4) {
        if (bytes[i] < 250 || bytes[i + 1] < 250 || bytes[i + 2] < 250) nonWhite++;
    }
    XCTAssertGreaterThan(nonWhite, (NSUInteger)20, @"CoreText should render visible glyphs");
}

- (void)test11_MetalDeviceAndCommandQueue {
    id<MTLDevice> dev = MTLCreateSystemDefaultDevice();
    XCTAssertNotNil(dev, @"MTLCreateSystemDefaultDevice returned nil");
    if (!dev) return;
    id<MTLBuffer> buf = [dev newBufferWithLength:4096 options:MTLResourceStorageModeShared];
    XCTAssertNotNil(buf);
    memset(buf.contents, 0xA5, 4096);
    XCTAssertEqual(((uint8_t *)buf.contents)[2048], (uint8_t)0xA5);

    id<MTLCommandQueue> q = [dev newCommandQueue];
    XCTAssertNotNil(q);
    id<MTLCommandBuffer> cb = [q commandBuffer];
    XCTAssertNotNil(cb);
    [cb commit];
    [cb waitUntilCompleted];
    XCTAssertEqual(cb.status, MTLCommandBufferStatusCompleted);
    NSString *info = [NSString stringWithFormat:@"  INFO MetalDevice=%@", dev.name];
    [gReportLines addObject:info];
}

- (void)test12_UIKitViewsAndSFSymbols {
    CGRect bounds = [UIScreen mainScreen].bounds;
    XCTAssertGreaterThan(bounds.size.width, 100.0);
    XCTAssertGreaterThan(bounds.size.height, 100.0);
    UILabel *lbl = [[UILabel alloc] initWithFrame:CGRectMake(0, 0, 200, 40)];
    lbl.text = @"Harmonios XCTest";
    [lbl sizeToFit];
    XCTAssertGreaterThan(lbl.bounds.size.width, 10.0);

    UIImage *sym = [UIImage systemImageNamed:@"gear"];
    XCTAssertNotNil(sym, @"SF Symbol 'gear' should load from CoreGlyphs.bundle");
}

- (void)test13_NetworkingLoopbackTCP {
    int srv = socket(AF_INET, SOCK_STREAM, 0);
    XCTAssertGreaterThanOrEqual(srv, 0);
    int yes = 1;
    setsockopt(srv, SOL_SOCKET, SO_REUSEADDR, &yes, sizeof(yes));

    struct sockaddr_in addr;
    memset(&addr, 0, sizeof(addr));
    addr.sin_family = AF_INET;
    addr.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    addr.sin_port = 0;
    XCTAssertEqual(bind(srv, (struct sockaddr *)&addr, sizeof(addr)), 0);
    XCTAssertEqual(listen(srv, 4), 0);

    socklen_t alen = sizeof(addr);
    XCTAssertEqual(getsockname(srv, (struct sockaddr *)&addr, &alen), 0);

    int cli = socket(AF_INET, SOCK_STREAM, 0);
    XCTAssertGreaterThanOrEqual(cli, 0);
    XCTAssertEqual(connect(cli, (struct sockaddr *)&addr, sizeof(addr)), 0);

    int acc = accept(srv, NULL, NULL);
    XCTAssertGreaterThanOrEqual(acc, 0);

    const char *ping = "HM_TCP_OK";
    XCTAssertEqual(send(cli, ping, strlen(ping), 0), (ssize_t)strlen(ping));
    char buf[32] = {0};
    XCTAssertEqual(recv(acc, buf, sizeof(buf) - 1, 0), (ssize_t)strlen(ping));
    XCTAssertEqual(strcmp(buf, ping), 0);

    close(acc);
    close(cli);
    close(srv);
}

- (void)test14_NotificationCenterAndTimer {
    __block BOOL fired = NO;
    NSString *noteName = @"HMXCTestLocalNote";
    id tok = [[NSNotificationCenter defaultCenter] addObserverForName:noteName object:nil queue:nil usingBlock:^(NSNotification *n) {
        if ([n.userInfo[@"ok"] boolValue]) fired = YES;
    }];
    [[NSNotificationCenter defaultCenter] postNotificationName:noteName object:nil userInfo:@{@"ok": @YES}];
    [[NSNotificationCenter defaultCenter] removeObserver:tok];
    XCTAssertTrue(fired);
}

@end

static NSString *HMRunAllSystemXCTests(void) {
    double tStart = HMNowMs();
    gReportLines = [NSMutableArray array];
    gPassed = 0;
    gFailed = 0;

    NSArray<NSInvocation *> *invs = [[HarmoniosSystemTests testInvocations]
        sortedArrayUsingComparator:^NSComparisonResult(NSInvocation *a, NSInvocation *b) {
            return [NSStringFromSelector(a.selector) compare:NSStringFromSelector(b.selector)];
        }];

    for (NSInvocation *inv in invs) {
        NSString *selName = NSStringFromSelector(inv.selector);
        gCurrentIssues = 0;
        double t0 = HMNowMs();
        HarmoniosSystemTests *tc = [HarmoniosSystemTests testCaseWithInvocation:inv];
        tc.continueAfterFailure = YES;
        @try {
            [tc setUp];
            [inv invokeWithTarget:tc];
            [tc tearDown];
        } @catch (NSException *ex) {
            gCurrentIssues++;
            NSString *exLine = [NSString stringWithFormat:@"  EXCEPTION %@: %@ (%@)", selName, ex.name, ex.reason];
            [gReportLines addObject:exLine];
            fprintf(stderr, "[XCTEST] %s\n", exLine.UTF8String);
        }
        double dt = HMNowMs() - t0;
        BOOL ok = (gCurrentIssues == 0);
        if (ok) gPassed++; else gFailed++;
        NSString *line = [NSString stringWithFormat:@"%@ %@ (%.1f ms)", ok ? @"PASS" : @"FAIL", selName, dt];
        [gReportLines addObject:line];
        fprintf(stderr, "[XCTEST] %s\n", line.UTF8String);
        fflush(stderr);
    }

    double totalMs = HMNowMs() - tStart;
    NSString *summary = [NSString stringWithFormat:@"=== SUMMARY: %lu passed, %lu failed (%.1f ms total) ===\n%@",
                         (unsigned long)gPassed, (unsigned long)gFailed, totalMs,
                         [gReportLines componentsJoinedByString:@"\n"]];
    fprintf(stderr, "\n[XCTEST] %s\n[XCTEST_DONE]\n", summary.UTF8String);
    fflush(stderr);

    [summary writeToFile:@"/tmp/harmonios_xctest_report.txt" atomically:YES encoding:NSUTF8StringEncoding error:nil];
    return summary;
}

@interface HMXCTestAppDelegate : UIResponder <UIApplicationDelegate>
@property (strong, nonatomic) UIWindow *window;
@end

@implementation HMXCTestAppDelegate

- (BOOL)application:(UIApplication *)application didFinishLaunchingWithOptions:(NSDictionary *)launchOptions {
    self.window = [[UIWindow alloc] initWithFrame:[UIScreen mainScreen].bounds];
    UIViewController *vc = [[UIViewController alloc] init];
    vc.view.backgroundColor = [UIColor colorWithRed:0.08 green:0.10 blue:0.14 alpha:1.0];

    UITextView *tv = [[UITextView alloc] initWithFrame:CGRectInset(vc.view.bounds, 16, 60)];
    tv.autoresizingMask = UIViewAutoresizingFlexibleWidth | UIViewAutoresizingFlexibleHeight;
    tv.backgroundColor = [UIColor clearColor];
    tv.textColor = [UIColor whiteColor];
    tv.font = [UIFont monospacedSystemFontOfSize:13 weight:UIFontWeightRegular];
    tv.editable = NO;
    tv.text = @"Running HarmoniosSystemTests (XCTest)...\n";
    [vc.view addSubview:tv];

    self.window.rootViewController = vc;
    [self.window makeKeyAndVisible];

    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(200 * NSEC_PER_MSEC)), dispatch_get_main_queue(), ^{
        NSString *summary = HMRunAllSystemXCTests();
        tv.text = summary;
        vc.view.backgroundColor = (gFailed == 0)
            ? [UIColor colorWithRed:0.05 green:0.25 blue:0.12 alpha:1.0]
            : [UIColor colorWithRed:0.35 green:0.08 blue:0.08 alpha:1.0];
    });
    return YES;
}

@end

int main(int argc, char *argv[]) {
    @autoreleasepool {
        for (int i = 1; i < argc; i++) {
            if (strcmp(argv[i], "--cli") == 0) {
                HMRunAllSystemXCTests();
                return gFailed == 0 ? 0 : 1;
            }
        }
        return UIApplicationMain(argc, argv, nil, NSStringFromClass([HMXCTestAppDelegate class]));
    }
}
