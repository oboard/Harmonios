import type { GestureResponderEvent } from "nsh";
import {
  Canvas,
  Easing,
  Image,
  Scroll,
  Text,
  View,
  cleanup,
  createMotion,
  mount,
  signal,
} from "nsh";
import { Input } from "nsh/base";
import { Window, currentWindow, titleBar } from "nsh/desktop";
import { EmulatorNative } from "harmonios-emulator-native";

type DeviceProfile = "iphone" | "duo" | "watch";

interface SessionState {
  profile: DeviceProfile;
  duoUnfolded: boolean;
  booting: boolean;
  deviceName: string;
  width: number;
  height: number;
  previewWidth: number;
  previewHeight: number;
  seq: number;
  bytes: number;
  baseUrl: string;
  status: string;
  imagePath: string;
  traps: number;
  tlsTraps: number;
  pacStripped: number;
  elapsedMs: number;
  returned: number | null;
  consoleLines: string[];
  lastEvent: string;
}

interface DragState {
  startLx: number;
  startLy: number;
  startPageX: number;
  startPageY: number;
  startDevX: number;
  startDevY: number;
  currLx: number;
  currLy: number;
  currDevX: number;
  currDevY: number;
  startedAt: number;
}

const HEADER_HEIGHT = 38;

function parseState(raw: string, fallback: SessionState): SessionState {
  try {
    return JSON.parse(raw) as SessionState;
  } catch {
    return fallback;
  }
}

function HudPill(props: {
  label: string;
  active?: boolean;
  danger?: boolean;
  onPress: () => void;
}) {
  const bgColor = props.danger
    ? "rgba(239,68,68,0.22)"
    : props.active
      ? "rgba(56,189,248,0.22)"
      : "rgba(255,255,255,0.06)";
  const borderColor = props.danger
    ? "rgba(248,113,113,0.45)"
    : props.active
      ? "rgba(56,189,248,0.45)"
      : "rgba(255,255,255,0.08)";
  const textColor = props.danger
    ? "#fecaca"
    : props.active
      ? "#bae6fd"
      : "#d4d4d8";

  return (
    <View
      role="button"
      onPress={props.onPress}
      desktop={{ windowDrag: false }}
      style={{
        height: 24,
        paddingHorizontal: 8,
        borderRadius: 6,
        borderCurve: "continuous",
        alignItems: "center",
        justifyContent: "center",
        backgroundColor: bgColor,
        borderWidth: 1,
        borderColor,
      }}
      hoverStyle={{ backgroundColor: "rgba(255,255,255,0.14)" }}
    >
      <Text
        style={{
          fontSize: 11,
          fontWeight: "600",
          color: textColor,
        }}
      >
        {props.label}
      </Text>
    </View>
  );
}

const EMPTY_STATE: SessionState = {
  profile: "iphone",
  duoUnfolded: false,
  booting: false,
  deviceName: "iPhone (iOS 27.3)",
  width: 1272,
  height: 2860,
  previewWidth: 360,
  previewHeight: 810,
  seq: 0,
  bytes: 0,
  baseUrl: "",
  status: "ready",
  imagePath: "",
  traps: 0,
  tlsTraps: 0,
  pacStripped: 0,
  elapsedMs: 0,
  returned: null,
  consoleLines: [],
  lastEvent: "",
};

export function App() {
  const winRef = (() => {
    try {
      return currentWindow();
    } catch {
      return null;
    }
  })();

  const state = signal<SessionState>(parseState(EmulatorNative.getState(), EMPTY_STATE));
  const settledSeq = signal(0);
  const stageSize = signal({ width: 340, height: 680 });
  const pinnedOnTop = signal(false);
  const consoleOpen = signal(false);
  const imageInput = signal("");
  const drag = signal<DragState | null>(null);
  const lastFeedback = signal<{ text: string; px: number; py: number } | null>(null);
  const tapMotion = createMotion({ initial: { opacity: 0, scale: 0.4 } });

  const refresh = () => {
    state.set(parseState(EmulatorNative.getState(), state()));
  };

  const timer = setInterval(refresh, 120);
  cleanup(() => clearInterval(timer));

  const screenDims = () => {
    const s = state();
    const fw = Math.max(1, s.width || 1272);
    const fh = Math.max(1, s.height || 2860);
    const ratio = fh / fw;
    const st = stageSize();
    const availW = Math.max(160, st.width - 24);
    const availH = Math.max(220, st.height - 24);
    const h = Math.min(availH, availW * ratio);
    const w = h / ratio;
    return { width: Math.round(w), height: Math.round(h), fw, fh };
  };

  const toDeviceCoords = (lx: number, ly: number) => {
    const d = screenDims();
    const clampedX = Math.max(0, Math.min(d.width, lx));
    const clampedY = Math.max(0, Math.min(d.height, ly));
    const devX = Math.max(0, Math.min(d.fw - 1, Math.round((clampedX / Math.max(1, d.width)) * d.fw)));
    const devY = Math.max(0, Math.min(d.fh - 1, Math.round((clampedY / Math.max(1, d.height)) * d.fh)));
    return { lx: clampedX, ly: clampedY, devX, devY };
  };

  const playRipple = (px: number, py: number, text: string, big = false) => {
    lastFeedback.set({ text, px, py });
    tapMotion.play({
      duration: big ? 460 : 320,
      easing: Easing.out(Easing.cubic),
      keyframes: { opacity: [0.92, 0], scale: [0.45, big ? 2.3 : 1.7] },
    });
  };

  const onResponderGrant = (e: GestureResponderEvent) => {
    const p = toDeviceCoords(e.locationX, e.locationY);
    drag.set({
      startLx: p.lx,
      startLy: p.ly,
      startPageX: e.pageX,
      startPageY: e.pageY,
      startDevX: p.devX,
      startDevY: p.devY,
      currLx: p.lx,
      currLy: p.ly,
      currDevX: p.devX,
      currDevY: p.devY,
      startedAt: Date.now(),
    });
  };

  const onResponderMove = (e: GestureResponderEvent) => {
    const s = drag();
    if (!s) return;
    const p = toDeviceCoords(s.startLx + (e.pageX - s.startPageX), s.startLy + (e.pageY - s.startPageY));
    drag.set({ ...s, currLx: p.lx, currLy: p.ly, currDevX: p.devX, currDevY: p.devY });
  };

  const onResponderRelease = (e: GestureResponderEvent) => {
    const s = drag();
    drag.set(null);
    if (!s) return;
    const end = toDeviceCoords(s.startLx + (e.pageX - s.startPageX), s.startLy + (e.pageY - s.startPageY));
    const elapsed = Math.max(60, Date.now() - s.startedAt);
    const moved = Math.abs(end.devX - s.startDevX) + Math.abs(end.devY - s.startDevY);

    if (moved > 24) {
      const dur = Math.max(120, Math.min(1200, elapsed));
      playRipple(end.lx, end.ly, `Swipe (${s.startDevX},${s.startDevY}) → (${end.devX},${end.devY})`);
      state.set(parseState(EmulatorNative.sendSwipe(s.startDevX, s.startDevY, end.devX, end.devY, dur), state()));
    } else if (elapsed >= 520) {
      playRipple(end.lx, end.ly, `Long Press (${end.devX}, ${end.devY})`, true);
      state.set(parseState(EmulatorNative.sendLongPress(end.devX, end.devY), state()));
    } else {
      playRipple(end.lx, end.ly, `Tap (${end.devX}, ${end.devY})`);
      state.set(parseState(EmulatorNative.sendTap(end.devX, end.devY), state()));
    }
  };

  const togglePin = () => {
    const next = !pinnedOnTop();
    pinnedOnTop.set(next);
    winRef?.set({ level: next ? "floating" : "normal" });
  };

  const switchProfile = (next: DeviceProfile) => {
    settledSeq.set(0);
    state.set(parseState(EmulatorNative.setProfile(next), state()));
  };

  const toggleDuoPosture = () => {
    settledSeq.set(0);
    state.set(parseState(EmulatorNative.setDuoUnfolded(!state().duoUnfolded), state()));
  };

  const toggleBootIos = () => {
    if (state().booting) {
      state.set(parseState(EmulatorNative.stopIos(), state()));
    } else {
      settledSeq.set(0);
      state.set(parseState(EmulatorNative.bootIos(), state()));
    }
  };

  const runImage = () => {
    const path = imageInput().trim();
    if (!path) return;
    state.set(parseState(EmulatorNative.runImage(path), state()));
  };

  const frameUrl = (seq: number) => {
    const base = state().baseUrl;
    return base && seq > 0 ? `${base}/frame.bmp?seq=${seq}` : "";
  };

  const trafficLeft = () => Math.max(72, titleBar().left + 8);

  return (
      <View style={{ flex: 1, backgroundColor: "#0e1014" }}>
        {/* Dedicated non-overlapping macOS header bar (matches inspector MirroringView) */}
        <View
          desktop={{ windowDrag: true }}
          style={{
            height: HEADER_HEIGHT,
            paddingLeft: trafficLeft(),
            paddingRight: 10,
            flexDirection: "row",
            alignItems: "center",
            justifyContent: "space-between",
            backgroundColor: "#14161b",
            borderBottomWidth: 1,
            borderBottomColor: "rgba(255,255,255,0.08)",
            gap: 8,
          }}
        >
          <View style={{ flex: 1, flexDirection: "row", alignItems: "center", gap: 6 }}>
            <View
              style={{
                width: 6,
                height: 6,
                borderRadius: 999,
                backgroundColor:
                  state().status === "live" || state().status === "presenting"
                    ? "#34d399"
                    : state().booting
                      ? "#38bdf8"
                      : state().seq > 0
                        ? "#34d399"
                        : "#f59e0b",
              }}
            />
            <Text class="line-clamp-1" style={{ fontSize: 11, fontWeight: "600", color: "#f4f4f5" }}>
              {state().deviceName}
            </Text>
          </View>
          <View style={{ flexDirection: "row", alignItems: "center", gap: 4 }}>
            <HudPill
              label="iPhone"
              active={state().profile === "iphone"}
              onPress={() => switchProfile("iphone")}
            />
            <HudPill
              label="Duo"
              active={state().profile === "duo"}
              onPress={() => switchProfile("duo")}
            />
            <HudPill
              label="Watch"
              active={state().profile === "watch"}
              onPress={() => switchProfile("watch")}
            />
            <If when={state().profile === "duo"}>
              <HudPill
                label={state().duoUnfolded ? "Fold" : "Unfold"}
                active={state().duoUnfolded}
                onPress={toggleDuoPosture}
              />
            </If>
            <HudPill
              label={state().booting ? "Stop" : "Boot iOS"}
              active={!state().booting}
              danger={state().booting}
              onPress={toggleBootIos}
            />
            <HudPill label="Logs" active={consoleOpen()} onPress={() => consoleOpen.set(!consoleOpen())} />
            <HudPill label="Pin" active={pinnedOnTop()} onPress={togglePin} />
          </View>
        </View>

        {/* Dark titanium mirroring stage */}
        <View
          style={{ flex: 1, alignItems: "center", justifyContent: "center", padding: 10 }}
          onLayout={(e) => {
            stageSize.set({
              width: e.bounds.size.width,
              height: e.bounds.size.height,
            });
          }}
        >
          <View
            style={{
              padding: 7,
              borderRadius:
                state().profile === "watch"
                  ? 40
                  : state().profile === "duo"
                    ? state().duoUnfolded
                      ? 24
                      : 28
                    : 32,
              borderCurve: "continuous",
              backgroundColor: "#14161b",
              borderWidth: 1,
              borderColor: "rgba(255,255,255,0.14)",
              boxShadow: "0 14px 36px rgba(0,0,0,0.55)",
            }}
          >
            <View
              onStartShouldSetResponder={() => true}
              onMoveShouldSetResponder={() => true}
              onResponderGrant={onResponderGrant}
              onResponderMove={onResponderMove}
              onResponderRelease={onResponderRelease}
              onResponderTerminate={() => drag.set(null)}
              style={{
                width: screenDims().width,
                height: screenDims().height,
                borderRadius:
                  state().profile === "watch"
                    ? 33
                    : state().profile === "duo"
                      ? state().duoUnfolded
                        ? 18
                        : 22
                      : 27,
                borderCurve: "continuous",
                overflow: "hidden",
                backgroundColor: "#000000",
                position: "relative",
              }}
            >
              {/* Double-buffered live mirroring frames from runtime::host::MirrorServer */}
              <If when={settledSeq() > 0}>
                <Image
                  src={frameUrl(settledSeq())}
                  fadeDuration={0}
                  style={{
                    position: "absolute",
                    left: 0,
                    top: 0,
                    width: screenDims().width,
                    height: screenDims().height,
                    pointerEvents: "none",
                  }}
                />
              </If>
              <If when={state().seq > 0}>
                <Image
                  src={frameUrl(state().seq)}
                  fadeDuration={0}
                  onLoad={() => {
                    const s = state().seq;
                    if (s > settledSeq()) settledSeq.set(s);
                  }}
                  style={{
                    position: "absolute",
                    left: 0,
                    top: 0,
                    width: screenDims().width,
                    height: screenDims().height,
                    pointerEvents: "none",
                  }}
                />
              </If>

              {/* Swipe trajectory overlay */}
              <If when={Boolean(drag())}>
                <Canvas
                  style={{
                    position: "absolute",
                    left: 0,
                    top: 0,
                    width: screenDims().width,
                    height: screenDims().height,
                    pointerEvents: "none",
                  }}
                  draw={(ctx) => {
                    const d = drag();
                    if (!d) return;
                    ctx.beginPath();
                    ctx.moveTo(d.startLx, d.startLy);
                    ctx.lineTo(d.currLx, d.currLy);
                    ctx.strokeStyle = "rgba(56,189,248,0.85)";
                    ctx.lineWidth = 3;
                    ctx.stroke();
                  }}
                />
              </If>

              {/* Touch ripple feedback */}
              <If when={Boolean(lastFeedback())}>
                <View
                  style={{
                    position: "absolute",
                    left: (lastFeedback()?.px ?? 0) - 16,
                    top: (lastFeedback()?.py ?? 0) - 16,
                    width: 32,
                    height: 32,
                    borderRadius: 16,
                    borderWidth: 2,
                    borderColor: "#38bdf8",
                    backgroundColor: "rgba(56,189,248,0.22)",
                    pointerEvents: "none",
                    ...tapMotion.style,
                  }}
                />
              </If>

              {/* Interactive Home Indicator */}
              <If when={state().profile === "iphone" || state().profile === "duo"}>
                <View
                  role="button"
                  onPress={() => state.set(parseState(EmulatorNative.sendKey("home"), state()))}
                  style={{
                    position: "absolute",
                    bottom: 6,
                    left: screenDims().width / 2 - 56,
                    width: 112,
                    height: 16,
                  }}
                />
              </If>
            </View>
          </View>
        </View>

        {/* Bottom action dock: hardware keys + Run Mach-O image */}
        <View
          style={{
            paddingHorizontal: 10,
            paddingVertical: 8,
            backgroundColor: "#14161b",
            borderTopWidth: 1,
            borderTopColor: "rgba(255,255,255,0.08)",
            gap: 6,
          }}
        >
          <View style={{ flexDirection: "row", alignItems: "center", gap: 6 }}>
            <Input
              value={imageInput()}
              onChange={(e) => imageInput.set(e.value)}
              onSubmit={runImage}
              placeholder="Path to arm64/arm64e Mach-O..."
              style={{
                flex: 1,
                height: 28,
                paddingHorizontal: 8,
                borderRadius: 6,
                backgroundColor: "#0c0d10",
                borderWidth: 1,
                borderColor: "rgba(255,255,255,0.10)",
                color: "#f4f4f5",
                fontSize: 11,
              }}
            />
            <HudPill label="Run" active onPress={runImage} />
          </View>
          <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between" }}>
            <View style={{ flexDirection: "row", gap: 4 }}>
              <HudPill label="Home" onPress={() => state.set(parseState(EmulatorNative.sendKey("home"), state()))} />
              <HudPill label="Switcher" onPress={() => state.set(parseState(EmulatorNative.sendKey("app_switch"), state()))} />
              <HudPill label="Power" onPress={() => state.set(parseState(EmulatorNative.sendKey("power"), state()))} />
            </View>
            <Text style={{ fontSize: 10, color: "#a1a1aa" }}>
              {`${state().status} · ${state().traps} traps`}
            </Text>
          </View>
        </View>

        {/* Collapsible live console drawer */}
        <If when={consoleOpen()}>
          <View
            style={{
              height: 150,
              backgroundColor: "#090a0d",
              borderTopWidth: 1,
              borderTopColor: "rgba(255,255,255,0.08)",
              padding: 8,
            }}
          >
            <View style={{ flexDirection: "row", justifyContent: "space-between", marginBottom: 4 }}>
              <Text style={{ fontSize: 10, fontWeight: "700", color: "#94a3b8" }}>CONSOLE</Text>
              <HudPill label="Clear" onPress={() => state.set(parseState(EmulatorNative.clearLogs(), state()))} />
            </View>
            <Scroll style={{ flex: 1 }}>
              {state().consoleLines.map((line) => (
                <Text style={{ fontSize: 10, color: "#cbd5e1", fontFamily: "Menlo" }}>
                  {line}
                </Text>
              ))}
            </Scroll>
          </View>
        </If>
      </View>
  );
}

mount(() => (
  <Window
    id="main"
    title="Harmonios Emulator"
    titleBar={{ style: "hidden", height: HEADER_HEIGHT }}
    defaultSize={{ width: 540, height: 860 }}
    minSize={{ width: 460, height: 560 }}
  >
    {App}
  </Window>
));
