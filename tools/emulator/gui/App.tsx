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
import { Window } from "nsh/desktop";
import { EmulatorNative } from "harmonios-emulator-native";

type DeviceProfile = "iphone" | "duo" | "watch";
type DrawerTab = "none" | "logs" | "info" | "controls" | "create";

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

interface DeviceEntry {
  id: string;
  name: string;
  model: string;
  profile: DeviceProfile;
  osVersion: string;
  osName: string;
  duoUnfolded: boolean;
  available: boolean;
  dataDir: string;
  createdAt: number;
}

interface DeviceStore {
  selectedId: string;
  devices: DeviceEntry[];
}

const EMPTY_STORE: DeviceStore = {
  selectedId: "",
  devices: [],
};

function parseStore(raw: string, fallback: DeviceStore): DeviceStore {
  try {
    const parsed = JSON.parse(raw) as DeviceStore;
    if (parsed && Array.isArray(parsed.devices)) {
      return parsed;
    }
    return fallback;
  } catch {
    return fallback;
  }
}

const EMPTY_STATE: SessionState = {
  profile: "duo",
  duoUnfolded: true,
  booting: false,
  deviceName: "iPhone Duo",
  width: 2853,
  height: 2007,
  previewWidth: 640,
  previewHeight: 450,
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
  lastEvent: "ready",
};

const BG_SIDEBAR = "#222334";
const BG_CANVAS = "#1d1e2a";
const BORDER_SUBTLE = "rgba(255,255,255,0.08)";
const PILL_BG = "rgba(255,255,255,0.07)";
const PILL_BORDER = "rgba(255,255,255,0.11)";
const PILL_HOVER = "rgba(255,255,255,0.14)";
const ACCENT_BLUE = "#3b82f6";
const TEXT_PRIMARY = "#f3f4f8";
const TEXT_MUTED = "#8d90a6";

function parseState(raw: string, fallback: SessionState): SessionState {
  try {
    return JSON.parse(raw) as SessionState;
  } catch {
    return fallback;
  }
}

type VectorIconName =
  | "plus"
  | "filter"
  | "sidebar"
  | "search"
  | "keyboard"
  | "window"
  | "zoom-out"
  | "zoom-in"
  | "zoom-fit"
  | "chevron-down"
  | "play"
  | "stop"
  | "more"
  | "sliders"
  | "logs"
  | "info"
  | "grid"
  | "capture"
  | "record"
  | "rotate"
  | "folded"
  | "unfolded"
  | "display"
  | "device-duo"
  | "device-iphone"
  | "device-watch";

function VectorIcon(props: {
  name: VectorIconName;
  size?: number;
  color?: string;
  active?: boolean;
}) {
  const s = props.size ?? 15;
  const stroke = props.color ?? (props.active ? ACCENT_BLUE : "#d6d8e5");
  return (
    <Canvas
      style={{ width: s, height: s }}
      draw={(ctx, size) => {
        const w = size.width;
        const h = size.height;
        ctx.clearRect(0, 0, w, h);
        ctx.strokeStyle = stroke;
        ctx.fillStyle = stroke;
        ctx.lineWidth = Math.max(1.25, s * 0.095);
        ctx.lineCap = "round";
        ctx.lineJoin = "round";
        const u = w / 16;

        const rrect = (x: number, y: number, rw: number, rh: number, r: number) => {
          ctx.beginPath();
          ctx.moveTo((x + r) * u, y * u);
          ctx.lineTo((x + rw - r) * u, y * u);
          ctx.quadraticCurveTo((x + rw) * u, y * u, (x + rw) * u, (y + r) * u);
          ctx.lineTo((x + rw) * u, (y + rh - r) * u);
          ctx.quadraticCurveTo((x + rw) * u, (y + rh) * u, (x + rw - r) * u, (y + rh) * u);
          ctx.lineTo((x + r) * u, (y + rh) * u);
          ctx.quadraticCurveTo(x * u, (y + rh) * u, x * u, (y + rh - r) * u);
          ctx.lineTo(x * u, (y + r) * u);
          ctx.quadraticCurveTo(x * u, y * u, (x + r) * u, y * u);
          ctx.closePath();
        };

        switch (props.name) {
          case "plus":
            ctx.beginPath();
            ctx.moveTo(8 * u, 3 * u);
            ctx.lineTo(8 * u, 13 * u);
            ctx.moveTo(3 * u, 8 * u);
            ctx.lineTo(13 * u, 8 * u);
            ctx.stroke();
            break;
          case "filter":
            ctx.beginPath();
            ctx.moveTo(2.5 * u, 4.5 * u);
            ctx.lineTo(13.5 * u, 4.5 * u);
            ctx.moveTo(4.5 * u, 8 * u);
            ctx.lineTo(11.5 * u, 8 * u);
            ctx.moveTo(6.5 * u, 11.5 * u);
            ctx.lineTo(9.5 * u, 11.5 * u);
            ctx.stroke();
            break;
          case "sidebar":
            rrect(2, 3, 12, 10, 2);
            ctx.stroke();
            ctx.beginPath();
            ctx.moveTo(6 * u, 3 * u);
            ctx.lineTo(6 * u, 13 * u);
            ctx.stroke();
            break;
          case "search":
            ctx.beginPath();
            ctx.arc(7 * u, 7 * u, 4.2 * u, 0, Math.PI * 2);
            ctx.stroke();
            ctx.beginPath();
            ctx.moveTo(10.2 * u, 10.2 * u);
            ctx.lineTo(13.5 * u, 13.5 * u);
            ctx.stroke();
            break;
          case "keyboard":
            rrect(1.5, 4, 13, 8, 1.8);
            ctx.stroke();
            for (const x of [4, 6.5, 9, 11.5]) {
              ctx.fillRect(x * u - 0.5 * u, 6.3 * u, 1.1 * u, 1.1 * u);
            }
            ctx.beginPath();
            ctx.moveTo(5 * u, 9.8 * u);
            ctx.lineTo(11 * u, 9.8 * u);
            ctx.stroke();
            break;
          case "window":
            rrect(2, 3, 12, 10, 2);
            ctx.stroke();
            ctx.beginPath();
            ctx.moveTo(2 * u, 6.2 * u);
            ctx.lineTo(14 * u, 6.2 * u);
            ctx.stroke();
            break;
          case "zoom-out":
            ctx.beginPath();
            ctx.arc(7 * u, 7 * u, 4.3 * u, 0, Math.PI * 2);
            ctx.stroke();
            ctx.beginPath();
            ctx.moveTo(5 * u, 7 * u);
            ctx.lineTo(9 * u, 7 * u);
            ctx.moveTo(10.2 * u, 10.2 * u);
            ctx.lineTo(13.5 * u, 13.5 * u);
            ctx.stroke();
            break;
          case "zoom-in":
            ctx.beginPath();
            ctx.arc(7 * u, 7 * u, 4.3 * u, 0, Math.PI * 2);
            ctx.stroke();
            ctx.beginPath();
            ctx.moveTo(5 * u, 7 * u);
            ctx.lineTo(9 * u, 7 * u);
            ctx.moveTo(7 * u, 5 * u);
            ctx.lineTo(7 * u, 9 * u);
            ctx.moveTo(10.2 * u, 10.2 * u);
            ctx.lineTo(13.5 * u, 13.5 * u);
            ctx.stroke();
            break;
          case "zoom-fit":
            ctx.beginPath();
            ctx.arc(7 * u, 7 * u, 4.3 * u, 0, Math.PI * 2);
            ctx.stroke();
            ctx.beginPath();
            ctx.arc(7 * u, 7 * u, 1.3 * u, 0, Math.PI * 2);
            ctx.fill();
            ctx.beginPath();
            ctx.moveTo(10.2 * u, 10.2 * u);
            ctx.lineTo(13.5 * u, 13.5 * u);
            ctx.stroke();
            break;
          case "chevron-down":
            ctx.beginPath();
            ctx.moveTo(4 * u, 6 * u);
            ctx.lineTo(8 * u, 10 * u);
            ctx.lineTo(12 * u, 6 * u);
            ctx.stroke();
            break;
          case "play":
            ctx.beginPath();
            ctx.moveTo(4.5 * u, 3 * u);
            ctx.lineTo(12.5 * u, 8 * u);
            ctx.lineTo(4.5 * u, 13 * u);
            ctx.closePath();
            ctx.fill();
            break;
          case "stop":
            rrect(4, 4, 8, 8, 1.4);
            ctx.fill();
            break;
          case "more":
            for (const cx of [4, 8, 12]) {
              ctx.beginPath();
              ctx.arc(cx * u, 8 * u, 1.15 * u, 0, Math.PI * 2);
              ctx.fill();
            }
            break;
          case "sliders":
            for (const [y, knob] of [
              [4.5, 6],
              [8, 10.5],
              [11.5, 5],
            ]) {
              ctx.beginPath();
              ctx.moveTo(2.5 * u, y * u);
              ctx.lineTo(13.5 * u, y * u);
              ctx.stroke();
              ctx.beginPath();
              ctx.arc(knob * u, y * u, 1.35 * u, 0, Math.PI * 2);
              ctx.fill();
            }
            break;
          case "logs":
            rrect(3, 2, 10, 12, 1.5);
            ctx.stroke();
            ctx.beginPath();
            ctx.moveTo(5.5 * u, 5.5 * u);
            ctx.lineTo(10.5 * u, 5.5 * u);
            ctx.moveTo(5.5 * u, 8 * u);
            ctx.lineTo(10.5 * u, 8 * u);
            ctx.moveTo(5.5 * u, 10.5 * u);
            ctx.lineTo(8.8 * u, 10.5 * u);
            ctx.stroke();
            break;
          case "info":
            ctx.beginPath();
            ctx.arc(8 * u, 8 * u, 5.5 * u, 0, Math.PI * 2);
            ctx.stroke();
            ctx.beginPath();
            ctx.arc(8 * u, 5.3 * u, 0.85 * u, 0, Math.PI * 2);
            ctx.fill();
            ctx.beginPath();
            ctx.moveTo(8 * u, 7.4 * u);
            ctx.lineTo(8 * u, 11.2 * u);
            ctx.stroke();
            break;
          case "grid":
            for (const gx of [3.2, 7.1, 11]) {
              for (const gy of [3.2, 7.1, 11]) {
                ctx.fillRect(gx * u, gy * u, 2 * u, 2 * u);
              }
            }
            break;
          case "capture":
            ctx.beginPath();
            ctx.moveTo(2.5 * u, 5.5 * u);
            ctx.lineTo(2.5 * u, 3 * u);
            ctx.lineTo(5.5 * u, 3 * u);
            ctx.moveTo(10.5 * u, 3 * u);
            ctx.lineTo(13.5 * u, 3 * u);
            ctx.lineTo(13.5 * u, 5.5 * u);
            ctx.moveTo(13.5 * u, 10.5 * u);
            ctx.lineTo(13.5 * u, 13 * u);
            ctx.lineTo(10.5 * u, 13 * u);
            ctx.moveTo(5.5 * u, 13 * u);
            ctx.lineTo(2.5 * u, 13 * u);
            ctx.lineTo(2.5 * u, 10.5 * u);
            ctx.stroke();
            ctx.beginPath();
            ctx.arc(8 * u, 8 * u, 2.3 * u, 0, Math.PI * 2);
            ctx.stroke();
            break;
          case "record":
            ctx.beginPath();
            ctx.arc(8 * u, 8 * u, 5.5 * u, 0, Math.PI * 2);
            ctx.stroke();
            ctx.beginPath();
            ctx.arc(8 * u, 8 * u, 2.4 * u, 0, Math.PI * 2);
            ctx.fill();
            break;
          case "rotate":
            rrect(4, 4, 7.2, 7.2, 1.4);
            ctx.stroke();
            ctx.beginPath();
            ctx.arc(8 * u, 8 * u, 5.8 * u, -0.3, 1.4);
            ctx.stroke();
            break;
          case "folded":
            rrect(4.5, 2.2, 7, 11.6, 1.6);
            ctx.stroke();
            break;
          case "unfolded":
            rrect(2, 3.2, 12, 9.6, 1.8);
            ctx.stroke();
            ctx.beginPath();
            ctx.moveTo(8 * u, 3.4 * u);
            ctx.lineTo(8 * u, 12.6 * u);
            ctx.stroke();
            break;
          case "display":
            rrect(2, 3.5, 12, 9, 1.8);
            ctx.stroke();
            break;
          case "device-duo":
            rrect(4.2, 2, 7.6, 12, 1.7);
            if (props.active) {
              ctx.fillStyle = "#60a5fa";
              ctx.fill();
              ctx.strokeStyle = "#11131d";
              ctx.stroke();
            } else {
              ctx.stroke();
            }
            break;
          case "device-iphone":
            rrect(4.5, 2, 7, 12, 1.7);
            if (props.active) {
              ctx.fillStyle = "#60a5fa";
              ctx.fill();
              ctx.strokeStyle = "#11131d";
              ctx.stroke();
            } else {
              ctx.stroke();
            }
            break;
          case "device-watch":
            rrect(4.5, 4, 7, 8, 2);
            ctx.stroke();
            ctx.beginPath();
            ctx.moveTo(6.2 * u, 2 * u);
            ctx.lineTo(9.8 * u, 2 * u);
            ctx.moveTo(6.2 * u, 14 * u);
            ctx.lineTo(9.8 * u, 14 * u);
            ctx.stroke();
            break;
        }
      }}
    />
  );
}

function PillGroup(props: { children: any; height?: number }) {
  return (
    <View
      desktop={{ windowDrag: false }}
      style={{
        height: props.height ?? 30,
        flexDirection: "row",
        alignItems: "center",
        paddingHorizontal: 4,
        borderRadius: 15,
        borderCurve: "continuous",
        backgroundColor: PILL_BG,
        borderWidth: 1,
        borderColor: PILL_BORDER,
        gap: 2,
      }}
    >
      {props.children}
    </View>
  );
}

function PillDivider() {
  return (
    <View
      style={{
        width: 1,
        height: 14,
        backgroundColor: "rgba(255,255,255,0.12)",
        marginHorizontal: 2,
      }}
    />
  );
}

function PillIconButton(props: {
  icon: VectorIconName;
  active?: boolean;
  danger?: boolean;
  color?: string;
  size?: number;
  width?: number;
  onPress: () => void;
}) {
  return (
    <View
      role="button"
      onPress={props.onPress}
      desktop={{ windowDrag: false }}
      style={{
        width: props.width ?? 28,
        height: 24,
        borderRadius: 12,
        alignItems: "center",
        justifyContent: "center",
        backgroundColor: props.danger
          ? "rgba(239,68,68,0.22)"
          : props.active
            ? "rgba(59,130,246,0.22)"
            : "transparent",
      }}
      hoverStyle={{ backgroundColor: PILL_HOVER }}
    >
      <VectorIcon
        name={props.icon}
        size={props.size ?? 14}
        active={props.active}
        color={props.danger ? "#f87171" : props.color}
      />
    </View>
  );
}

function App() {
  const store = signal<DeviceStore>(
    parseStore(EmulatorNative.listDevices(), EMPTY_STORE),
  );
  const state = signal<SessionState>(
    parseState(EmulatorNative.getState(), EMPTY_STATE),
  );
  const sidebarOpen = signal(true);
  const searchQuery = signal("");
  const drawerTab = signal<DrawerTab>("none");
  const zoomScale = signal(1.0);
  const keyboardOpen = signal(false);
  const stageSize = signal({ width: 760, height: 600 });
  const drag = signal<DragState | null>(null);
  const settledSeq = signal(0);
  const binaryPath = signal("");
  const newDevName = signal("");
  const newDevProfile = signal<DeviceProfile>("iphone");
  const newDevVersion = signal("27.3");
  const lastFeedback = signal<{ text: string; px: number; py: number } | null>(
    null,
  );
  const tapMotion = createMotion({ initial: { opacity: 0, scale: 0.4 } });

  const refreshState = () => {
    state.set(parseState(EmulatorNative.getState(), state()));
  };

  const refreshStore = () => {
    store.set(parseStore(EmulatorNative.listDevices(), store()));
  };

  const timer = setInterval(refreshState, 250);
  cleanup(() => clearInterval(timer));

  const activeDeviceEntry = (): DeviceEntry => {
    const s = store();
    return (
      s.devices.find((d) => d.id === s.selectedId) ??
      s.devices[0] ?? {
        id: "default",
        name: state().deviceName || "iPhone Duo",
        model: "Simulator",
        profile: state().profile,
        osVersion: "27.3",
        osName: state().profile === "watch" ? "watchOS" : "iOS",
        duoUnfolded: state().duoUnfolded,
        available: true,
        dataDir: "",
        createdAt: 0,
      }
    );
  };

  const filteredDevices = (wantAvailable: boolean) => {
    const q = searchQuery().trim().toLowerCase();
    return store().devices.filter((d) => {
      if (d.available !== wantAvailable) return false;
      if (!q) return true;
      return (
        d.name.toLowerCase().includes(q) ||
        d.model.toLowerCase().includes(q) ||
        d.osVersion.toLowerCase().includes(q)
      );
    });
  };

  const screenDims = () => {
    const s = state();
    const fw = Math.max(1, s.width || 2853);
    const fh = Math.max(1, s.height || 2007);
    const ratio = fh / fw;
    const st = stageSize();
    const availW = Math.max(220, st.width - 110);
    const availH = Math.max(220, st.height - 130);
    const baseH = Math.min(availH, availW * ratio);
    const baseW = baseH / ratio;
    const z = zoomScale();
    return {
      width: Math.round(baseW * z),
      height: Math.round(baseH * z),
      fw,
      fh,
    };
  };

  const toDeviceCoords = (lx: number, ly: number) => {
    const d = screenDims();
    const clampedX = Math.max(0, Math.min(d.width, lx));
    const clampedY = Math.max(0, Math.min(d.height, ly));
    const devX = Math.max(
      0,
      Math.min(d.fw - 1, Math.round((clampedX / Math.max(1, d.width)) * d.fw)),
    );
    const devY = Math.max(
      0,
      Math.min(
        d.fh - 1,
        Math.round((clampedY / Math.max(1, d.height)) * d.fh),
      ),
    );
    return { lx: clampedX, ly: clampedY, devX, devY };
  };

  const playRipple = (px: number, py: number, text: string, big = false) => {
    lastFeedback.set({ text, px, py });
    tapMotion.play({
      duration: big ? 440 : 300,
      easing: Easing.out(Easing.cubic),
      keyframes: { opacity: [0.9, 0], scale: [0.45, big ? 2.2 : 1.7] },
    });
  };

  const onResponderGrant = (e: GestureResponderEvent) => {
    const { locationX, locationY, pageX, pageY } = e.nativeEvent;
    const pt = toDeviceCoords(locationX, locationY);
    drag.set({
      startLx: pt.lx,
      startLy: pt.ly,
      startPageX: pageX,
      startPageY: pageY,
      startDevX: pt.devX,
      startDevY: pt.devY,
      currLx: pt.lx,
      currLy: pt.ly,
      currDevX: pt.devX,
      currDevY: pt.devY,
      startedAt: Date.now(),
    });
  };

  const onResponderMove = (e: GestureResponderEvent) => {
    const cur = drag();
    if (!cur) return;
    const dx = e.nativeEvent.pageX - cur.startPageX;
    const dy = e.nativeEvent.pageY - cur.startPageY;
    const pt = toDeviceCoords(cur.startLx + dx, cur.startLy + dy);
    drag.set({
      ...cur,
      currLx: pt.lx,
      currLy: pt.ly,
      currDevX: pt.devX,
      currDevY: pt.devY,
    });
  };

  const onResponderRelease = (e: GestureResponderEvent) => {
    const cur = drag();
    drag.set(null);
    if (!cur) return;
    const dx = e.nativeEvent.pageX - cur.startPageX;
    const dy = e.nativeEvent.pageY - cur.startPageY;
    const pt = toDeviceCoords(cur.startLx + dx, cur.startLy + dy);
    const distPx = Math.hypot(pt.lx - cur.startLx, pt.ly - cur.startLy);
    const heldMs = Date.now() - cur.startedAt;
    if (distPx < 10) {
      if (heldMs >= 450) {
        playRipple(pt.lx, pt.ly, "Hold", true);
        state.set(parseState(EmulatorNative.sendLongPress(pt.devX, pt.devY), state()));
      } else {
        playRipple(pt.lx, pt.ly, "Tap", false);
        state.set(parseState(EmulatorNative.sendTap(pt.devX, pt.devY), state()));
      }
    } else {
      playRipple(pt.lx, pt.ly, "Swipe", true);
      state.set(
        parseState(
          EmulatorNative.sendSwipe(
            cur.startDevX,
            cur.startDevY,
            pt.devX,
            pt.devY,
            Math.max(120, Math.min(700, heldMs)),
          ),
          state(),
        ),
      );
    }
  };

  const selectDeviceById = (id: string) => {
    store.set(parseStore(EmulatorNative.selectDevice(id), store()));
    refreshState();
  };

  const selectDevice = (profile: DeviceProfile) => {
    const match = store().devices.find((d) => d.profile === profile);
    if (match) {
      selectDeviceById(match.id);
    } else {
      state.set(parseState(EmulatorNative.setProfile(profile), state()));
    }
  };

  const createNewDevice = () => {
    const prof = newDevProfile();
    const model =
      prof === "duo"
        ? "Simulator"
        : prof === "watch"
          ? "Apple Watch Series 10"
          : "iPhone 16 Pro";
    store.set(
      parseStore(
        EmulatorNative.createDevice(
          newDevName().trim(),
          prof,
          model,
          newDevVersion().trim() || "27.3",
        ),
        store(),
      ),
    );
    newDevName.set("");
    drawerTab.set("none");
    refreshState();
  };

  const deleteSelectedDevice = () => {
    const cur = activeDeviceEntry();
    store.set(parseStore(EmulatorNative.deleteDevice(cur.id), store()));
    refreshState();
  };

  const toggleBoot = () => {
    if (state().booting) {
      state.set(parseState(EmulatorNative.stopIos(), state()));
    } else {
      state.set(parseState(EmulatorNative.bootIos(), state()));
    }
  };

  const toggleDrawer = (tab: DrawerTab) => {
    drawerTab.set(drawerTab() === tab ? "none" : tab);
  };

  const runBinary = () => {
    const path = binaryPath().trim();
    if (!path) return;
    state.set(parseState(EmulatorNative.runImage(path), state()));
  };

  const dims = () => screenDims();
  const isDuoUnfolded = () => state().profile === "duo" && state().duoUnfolded;
  const isWatch = () => state().profile === "watch";

  const frameUrl = (seq: number) => {
    const base = state().baseUrl;
    return base && seq > 0 ? `${base}/frame.png?seq=${seq}` : "";
  };

  return (
    <View
      style={{
        flex: 1,
        flexDirection: "row",
        backgroundColor: BG_CANVAS,
      }}
    >
      {/* Left Sidebar (DeviceHub / Xcode Simulator style) */}
      {() =>
        sidebarOpen() ? (
          <View
            style={{
              width: 230,
              backgroundColor: BG_SIDEBAR,
              borderRightWidth: 1,
              borderColor: BORDER_SUBTLE,
              flexDirection: "column",
            }}
          >
            {/* Sidebar top toolbar aligned with macOS traffic lights */}
            <View
              desktop={{ windowDrag: true }}
              style={{
                height: 46,
                paddingLeft: 76,
                paddingRight: 10,
                flexDirection: "row",
                alignItems: "center",
                justifyContent: "flex-end",
                gap: 6,
              }}
            >
              <PillGroup height={28}>
                <PillIconButton
                  icon="plus"
                  size={13}
                  active={drawerTab() === "create"}
                  onPress={() => toggleDrawer("create")}
                />
                <PillIconButton
                  icon="filter"
                  size={13}
                  onPress={() => {
                    searchQuery.set("");
                    refreshStore();
                  }}
                />
              </PillGroup>
              <PillGroup height={28}>
                <PillIconButton
                  icon="sidebar"
                  size={14}
                  onPress={() => sidebarOpen.set(false)}
                />
              </PillGroup>
            </View>

            {/* Search field */}
            <View
              style={{
                paddingHorizontal: 10,
                paddingBottom: 10,
              }}
            >
              <View
                style={{
                  height: 30,
                  borderRadius: 15,
                  backgroundColor: "rgba(255,255,255,0.08)",
                  borderWidth: 1,
                  borderColor: "rgba(255,255,255,0.08)",
                  flexDirection: "row",
                  alignItems: "center",
                  paddingHorizontal: 10,
                  gap: 6,
                }}
              >
                <VectorIcon name="search" size={13} color={TEXT_MUTED} />
                <Input
                  value={searchQuery()}
                  onChange={(e) => searchQuery.set(e.value)}
                  placeholder="Search"
                  style={{
                    flex: 1,
                    fontSize: 12,
                    color: TEXT_PRIMARY,
                    backgroundColor: "transparent",
                  }}
                />
              </View>
            </View>

            {/* Device list */}
            <Scroll style={{ flex: 1, paddingHorizontal: 10 }}>
              <Text
                style={{
                  fontSize: 11,
                  fontWeight: "600",
                  color: TEXT_MUTED,
                  paddingHorizontal: 8,
                  paddingVertical: 6,
                }}
              >
                Available
              </Text>

              <View style={{ gap: 2 }}>
                {() =>
                  filteredDevices(true).map((dev) => {
                    const selected = store().selectedId === dev.id;
                    const iconName: VectorIconName =
                      dev.profile === "duo"
                        ? "device-duo"
                        : dev.profile === "watch"
                          ? "device-watch"
                          : "device-iphone";
                    return (
                      <View
                        role="button"
                        onPress={() => selectDeviceById(dev.id)}
                        style={{
                          flexDirection: "row",
                          alignItems: "center",
                          paddingHorizontal: 8,
                          paddingVertical: 7,
                          borderRadius: 9,
                          borderCurve: "continuous",
                          backgroundColor: selected
                            ? "rgba(255,255,255,0.12)"
                            : "transparent",
                          gap: 9,
                        }}
                        hoverStyle={{
                          backgroundColor: selected
                            ? "rgba(255,255,255,0.14)"
                            : "rgba(255,255,255,0.06)",
                        }}
                      >
                        <View
                          style={{
                            width: 28,
                            height: 28,
                            borderRadius: 14,
                            backgroundColor: selected
                              ? "rgba(96,165,250,0.18)"
                              : "rgba(255,255,255,0.06)",
                            alignItems: "center",
                            justifyContent: "center",
                          }}
                        >
                          <VectorIcon
                            name={iconName}
                            size={16}
                            active={selected}
                            color={selected ? "#93c5fd" : "#8b8ea3"}
                          />
                        </View>
                        <View style={{ flex: 1 }}>
                          <Text
                            style={{
                              fontSize: 12.5,
                              fontWeight: selected ? "600" : "500",
                              color: selected ? TEXT_PRIMARY : "#d2d4e0",
                            }}
                          >
                            {dev.name}
                          </Text>
                          <Text
                            style={{
                              fontSize: 11,
                              color: TEXT_MUTED,
                              marginTop: 1,
                            }}
                          >
                            {dev.model}
                          </Text>
                        </View>
                        <Text
                          style={{
                            fontSize: 11,
                            color: TEXT_MUTED,
                          }}
                        >
                          {dev.osVersion}
                        </Text>
                      </View>
                    );
                  })
                }
              </View>

              <Text
                style={{
                  fontSize: 11,
                  fontWeight: "600",
                  color: TEXT_MUTED,
                  paddingHorizontal: 8,
                  paddingTop: 16,
                  paddingBottom: 6,
                }}
              >
                Unavailable
              </Text>

              <View style={{ gap: 2 }}>
                {() =>
                  filteredDevices(false).map((dev) => {
                    const selected = store().selectedId === dev.id;
                    const iconName: VectorIconName =
                      dev.profile === "duo"
                        ? "device-duo"
                        : dev.profile === "watch"
                          ? "device-watch"
                          : "device-iphone";
                    return (
                      <View
                        role="button"
                        onPress={() => selectDeviceById(dev.id)}
                        style={{
                          flexDirection: "row",
                          alignItems: "center",
                          paddingHorizontal: 8,
                          paddingVertical: 7,
                          borderRadius: 9,
                          borderCurve: "continuous",
                          opacity: 0.6,
                          backgroundColor: selected
                            ? "rgba(255,255,255,0.08)"
                            : "transparent",
                          gap: 9,
                        }}
                      >
                        <View
                          style={{
                            width: 28,
                            height: 28,
                            borderRadius: 14,
                            backgroundColor: "rgba(255,255,255,0.05)",
                            alignItems: "center",
                            justifyContent: "center",
                          }}
                        >
                          <VectorIcon name={iconName} size={16} color="#6b7085" />
                        </View>
                        <View style={{ flex: 1 }}>
                          <Text style={{ fontSize: 12.5, color: "#9da0b5" }}>
                            {dev.name}
                          </Text>
                          <Text style={{ fontSize: 11, color: TEXT_MUTED, marginTop: 1 }}>
                            {dev.model}
                          </Text>
                        </View>
                        <Text style={{ fontSize: 11, color: TEXT_MUTED }}>
                          {dev.osVersion}
                        </Text>
                      </View>
                    );
                  })
                }
              </View>
            </Scroll>
          </View>
        ) : null
      }

      {/* Main Content Area */}
      <View style={{ flex: 1, flexDirection: "column", backgroundColor: BG_CANVAS }}>
        {/* Unified Top Header Bar */}
        <View
          desktop={{ windowDrag: true }}
          style={{
            height: 46,
            paddingLeft: sidebarOpen() ? 16 : 78,
            paddingRight: 14,
            flexDirection: "row",
            alignItems: "center",
            justifyContent: "space-between",
          }}
        >
          {/* Left: optional sidebar reopen + Device title & OS subtitle */}
          <View style={{ flexDirection: "row", alignItems: "center", gap: 10 }}>
            {() =>
              !sidebarOpen() ? (
                <PillGroup height={28}>
                  <PillIconButton
                    icon="sidebar"
                    size={14}
                    onPress={() => sidebarOpen.set(true)}
                  />
                </PillGroup>
              ) : null
            }
            <View style={{ flexDirection: "column" }}>
              <View style={{ flexDirection: "row", alignItems: "center", gap: 6 }}>
                <Text
                  style={{
                    fontSize: 13,
                    fontWeight: "600",
                    color: TEXT_PRIMARY,
                  }}
                >
                  {() => activeDeviceEntry().name}
                </Text>
                {() =>
                  state().booting ? (
                    <View
                      style={{
                        width: 6,
                        height: 6,
                        borderRadius: 3,
                        backgroundColor: "#34d399",
                      }}
                    />
                  ) : null
                }
              </View>
              <Text
                style={{
                  fontSize: 11,
                  color: TEXT_MUTED,
                }}
              >
                {() => {
                  const dev = activeDeviceEntry();
                  const label = `${dev.osName} ${dev.osVersion}`;
                  return state().booting ? `${label} · Running` : label;
                }}
              </Text>
            </View>
          </View>

          {/* Right: 5 macOS Sequoia translucent toolbar pill groups */}
          <View style={{ flexDirection: "row", alignItems: "center", gap: 8 }}>
            <PillGroup>
              <PillIconButton
                icon="keyboard"
                active={keyboardOpen()}
                onPress={() => keyboardOpen.set(!keyboardOpen())}
              />
              <PillIconButton
                icon="window"
                onPress={() =>
                  state.set(parseState(EmulatorNative.sendKey("app_switch"), state()))
                }
              />
            </PillGroup>

            <PillGroup>
              <PillIconButton
                icon="zoom-out"
                onPress={() =>
                  zoomScale.set(Math.max(0.6, +(zoomScale() - 0.1).toFixed(2)))
                }
              />
              <PillIconButton
                icon="zoom-in"
                onPress={() =>
                  zoomScale.set(Math.min(1.35, +(zoomScale() + 0.1).toFixed(2)))
                }
              />
            </PillGroup>

            <PillGroup>
              <PillIconButton
                icon="zoom-fit"
                onPress={() => zoomScale.set(1.0)}
              />
              <PillIconButton
                icon="chevron-down"
                size={11}
                width={20}
                onPress={() => zoomScale.set(1.0)}
              />
            </PillGroup>

            <PillGroup>
              <PillIconButton
                icon={state().booting ? "stop" : "play"}
                danger={state().booting}
                color={state().booting ? "#f87171" : "#4ade80"}
                onPress={toggleBoot}
              />
              <PillIconButton
                icon="more"
                onPress={() => toggleDrawer("controls")}
              />
            </PillGroup>

            <PillGroup>
              <PillIconButton
                icon="sliders"
                active={drawerTab() === "controls"}
                onPress={() => toggleDrawer("controls")}
              />
              <PillDivider />
              <PillIconButton
                icon="logs"
                active={drawerTab() === "logs"}
                onPress={() => toggleDrawer("logs")}
              />
              <PillDivider />
              <PillIconButton
                icon="info"
                active={drawerTab() === "info"}
                onPress={() => toggleDrawer("info")}
              />
            </PillGroup>
          </View>
        </View>

        {/* Body: Device Stage + optional right inspector drawer */}
        <View style={{ flex: 1, flexDirection: "row" }}>
          {/* Center Stage */}
          <View
            onLayout={(e: any) => {
              const layout = e?.nativeEvent?.layout ?? e;
              const width = layout?.width ?? 0;
              const height = layout?.height ?? 0;
              if (width > 80 && height > 80) {
                stageSize.set({ width, height });
              }
            }}
            style={{
              flex: 1,
              alignItems: "center",
              justifyContent: "center",
              position: "relative",
            }}
          >
            {/* Hardware Bezel + Side Buttons + Live Interactive Screen */}
            <View
              style={{
                flexDirection: "row",
                alignItems: "center",
                justifyContent: "center",
              }}
            >
              {/* Outer Titanium/Aluminum Frame */}
              <View
                style={{
                  padding: isWatch() ? 10 : 9,
                  borderRadius: isWatch() ? 42 : isDuoUnfolded() ? 30 : 38,
                  borderCurve: "continuous",
                  backgroundColor: "#06070a",
                  borderWidth: 2.5,
                  borderColor: "#5c606c",
                  position: "relative",
                }}
              >
                {/* Live Touch Surface */}
                <View
                  onStartShouldSetResponder={() => true}
                  onMoveShouldSetResponder={() => true}
                  onResponderGrant={onResponderGrant}
                  onResponderMove={onResponderMove}
                  onResponderRelease={onResponderRelease}
                  style={{
                    width: dims().width,
                    height: dims().height,
                    borderRadius: isWatch() ? 32 : isDuoUnfolded() ? 22 : 30,
                    borderCurve: "continuous",
                    overflow: "hidden",
                    backgroundColor: "#090a0f",
                    position: "relative",
                  }}
                >
                  {/* Settled frame behind incoming frame to prevent flicker */}
                  {() =>
                    settledSeq() > 0 && settledSeq() !== state().seq ? (
                      <Image
                        src={frameUrl(settledSeq())}
                        fadeDuration={0}
                        style={{
                          position: "absolute",
                          top: 0,
                          left: 0,
                          width: dims().width,
                          height: dims().height,
                          pointerEvents: "none",
                        }}
                      />
                    ) : null
                  }
                  {() =>
                    state().seq > 0 && state().baseUrl ? (
                      <Image
                        src={frameUrl(state().seq)}
                        fadeDuration={0}
                        onLoad={() => {
                          const s = state().seq;
                          if (s > settledSeq()) settledSeq.set(s);
                        }}
                        style={{
                          position: "absolute",
                          top: 0,
                          left: 0,
                          width: dims().width,
                          height: dims().height,
                          pointerEvents: "none",
                        }}
                      />
                    ) : null
                  }

                  {/* Dynamic Island for iPhone */}
                  {() =>
                    state().profile === "iphone" ? (
                      <View
                        style={{
                          position: "absolute",
                          top: 9,
                          left: Math.round(dims().width / 2 - 42),
                          width: 84,
                          height: 22,
                          borderRadius: 11,
                          backgroundColor: "#000000",
                          pointerEvents: "none",
                        }}
                      />
                    ) : null
                  }

                  {/* Subtle center fold crease for iPhone Duo Unfolded */}
                  {() =>
                    isDuoUnfolded() ? (
                      <View
                        style={{
                          position: "absolute",
                          top: 0,
                          bottom: 0,
                          left: Math.round(dims().width / 2 - 1),
                          width: 2,
                          backgroundColor: "rgba(0,0,0,0.22)",
                          pointerEvents: "none",
                        }}
                      />
                    ) : null
                  }

                  {/* Touch feedback ripple */}
                  {() => {
                    const fb = lastFeedback();
                    if (!fb) return null;
                    return (
                      <View
                        style={{
                          position: "absolute",
                          left: fb.px - 18,
                          top: fb.py - 18,
                          width: 36,
                          height: 36,
                          borderRadius: 18,
                          borderWidth: 2,
                          borderColor: "#60a5fa",
                          backgroundColor: "rgba(96,165,250,0.24)",
                          pointerEvents: "none",
                        }}
                      />
                    );
                  }}
                </View>
              </View>

              {/* Hardware Side Buttons (right edge) */}
              <View
                style={{
                  marginLeft: 1,
                  flexDirection: "column",
                  gap: isWatch() ? 10 : 12,
                  alignItems: "flex-start",
                }}
              >
                <View
                  style={{
                    width: isWatch() ? 6 : 3,
                    height: isWatch() ? 28 : 42,
                    borderTopRightRadius: 3,
                    borderBottomRightRadius: 3,
                    backgroundColor: "#5c606c",
                  }}
                />
                <View
                  style={{
                    width: 3,
                    height: isWatch() ? 22 : 60,
                    borderTopRightRadius: 3,
                    borderBottomRightRadius: 3,
                    backgroundColor: "#5c606c",
                  }}
                />
              </View>
            </View>

            {/* Floating Bottom Action Pills (DeviceHub / Simulator style) */}
            <View
              style={{
                position: "absolute",
                bottom: 18,
                flexDirection: "row",
                alignItems: "center",
                gap: 8,
              }}
            >
              {/* Pill 1: Home Grid, Screenshot, Boot/Record */}
              <PillGroup height={34}>
                <PillIconButton
                  icon="grid"
                  size={15}
                  width={34}
                  onPress={() =>
                    state.set(parseState(EmulatorNative.sendKey("home"), state()))
                  }
                />
                <PillIconButton
                  icon="capture"
                  size={15}
                  width={34}
                  onPress={refreshState}
                />
                <PillIconButton
                  icon="record"
                  size={15}
                  width={34}
                  danger={state().booting}
                  onPress={toggleBoot}
                />
              </PillGroup>

              {/* Pill 2: Rotate, Folded, Unfolded (blue active), External Display */}
              <PillGroup height={34}>
                <PillIconButton
                  icon="rotate"
                  size={15}
                  width={34}
                  onPress={() => {
                    if (state().profile === "duo") {
                      state.set(
                        parseState(
                          EmulatorNative.setDuoUnfolded(!state().duoUnfolded),
                          state(),
                        ),
                      );
                    }
                  }}
                />
                <PillIconButton
                  icon="folded"
                  size={15}
                  width={34}
                  active={
                    state().profile === "iphone" ||
                    (state().profile === "duo" && !state().duoUnfolded)
                  }
                  onPress={() => {
                    if (state().profile === "duo") {
                      state.set(
                        parseState(EmulatorNative.setDuoUnfolded(false), state()),
                      );
                    } else {
                      selectDevice("iphone");
                    }
                  }}
                />
                <PillIconButton
                  icon="unfolded"
                  size={15}
                  width={34}
                  active={isDuoUnfolded()}
                  onPress={() => {
                    selectDevice("duo");
                    state.set(
                      parseState(EmulatorNative.setDuoUnfolded(true), state()),
                    );
                  }}
                />
                <PillIconButton
                  icon="display"
                  size={15}
                  width={34}
                  active={zoomScale() > 1.05}
                  onPress={() => zoomScale.set(zoomScale() > 1.05 ? 1.0 : 1.15)}
                />
              </PillGroup>
            </View>
          </View>

          {/* Collapsible Right Drawer (Logs / Info / Controls — hidden by default!) */}
          {() =>
            drawerTab() !== "none" ? (
              <View
                style={{
                  width: 300,
                  backgroundColor: BG_SIDEBAR,
                  borderLeftWidth: 1,
                  borderColor: BORDER_SUBTLE,
                  padding: 12,
                  gap: 10,
                }}
              >
                <View
                  style={{
                    flexDirection: "row",
                    alignItems: "center",
                    justifyContent: "space-between",
                  }}
                >
                  <Text
                    style={{
                      fontSize: 12,
                      fontWeight: "600",
                      color: TEXT_PRIMARY,
                    }}
                  >
                    {drawerTab() === "logs"
                      ? "Runtime Console"
                      : drawerTab() === "info"
                        ? "Device Information"
                        : drawerTab() === "create"
                          ? "New Simulator"
                          : "Simulator Controls"}
                  </Text>
                  <View
                    role="button"
                    onPress={() => drawerTab.set("none")}
                    style={{ paddingHorizontal: 6, paddingVertical: 2 }}
                  >
                    <Text style={{ fontSize: 11, color: TEXT_MUTED }}>Done</Text>
                  </View>
                </View>

                {drawerTab() === "create" ? (
                  <View style={{ gap: 10 }}>
                    <Text style={{ fontSize: 11, color: TEXT_MUTED }}>Device Name</Text>
                    <Input
                      value={newDevName()}
                      onChange={(e) => newDevName.set(e.value)}
                      onSubmit={createNewDevice}
                      placeholder="e.g. My iPhone 16 Pro"
                      style={{
                        height: 28,
                        borderRadius: 7,
                        paddingHorizontal: 8,
                        fontSize: 11.5,
                        color: TEXT_PRIMARY,
                        backgroundColor: "rgba(255,255,255,0.07)",
                        borderWidth: 1,
                        borderColor: BORDER_SUBTLE,
                      }}
                    />
                    <Text style={{ fontSize: 11, color: TEXT_MUTED }}>Device Type</Text>
                    <View style={{ flexDirection: "row", gap: 6 }}>
                      {(["duo", "iphone", "watch"] as DeviceProfile[]).map((p) => (
                        <View
                          role="button"
                          onPress={() => newDevProfile.set(p)}
                          style={{
                            flex: 1,
                            height: 28,
                            borderRadius: 7,
                            alignItems: "center",
                            justifyContent: "center",
                            backgroundColor:
                              newDevProfile() === p ? ACCENT_BLUE : PILL_BG,
                          }}
                        >
                          <Text style={{ fontSize: 11, color: TEXT_PRIMARY }}>
                            {p === "duo" ? "Duo" : p === "watch" ? "Watch" : "iPhone"}
                          </Text>
                        </View>
                      ))}
                    </View>
                    <Text style={{ fontSize: 11, color: TEXT_MUTED }}>OS Version</Text>
                    <Input
                      value={newDevVersion()}
                      onChange={(e) => newDevVersion.set(e.value)}
                      onSubmit={createNewDevice}
                      placeholder="27.3"
                      style={{
                        height: 28,
                        borderRadius: 7,
                        paddingHorizontal: 8,
                        fontSize: 11.5,
                        color: TEXT_PRIMARY,
                        backgroundColor: "rgba(255,255,255,0.07)",
                        borderWidth: 1,
                        borderColor: BORDER_SUBTLE,
                      }}
                    />
                    <View
                      role="button"
                      onPress={createNewDevice}
                      style={{
                        height: 32,
                        borderRadius: 8,
                        backgroundColor: ACCENT_BLUE,
                        alignItems: "center",
                        justifyContent: "center",
                        marginTop: 4,
                      }}
                    >
                      <Text style={{ fontSize: 12, fontWeight: "600", color: "#fff" }}>
                        Create Simulator
                      </Text>
                    </View>
                  </View>
                ) : drawerTab() === "controls" ? (
                  <View style={{ gap: 10 }}>
                    <View
                      role="button"
                      onPress={toggleBoot}
                      style={{
                        height: 32,
                        borderRadius: 8,
                        backgroundColor: state().booting
                          ? "rgba(239,68,68,0.22)"
                          : ACCENT_BLUE,
                        alignItems: "center",
                        justifyContent: "center",
                      }}
                    >
                      <Text style={{ fontSize: 12, fontWeight: "600", color: "#fff" }}>
                        {state().booting ? "Stop iOS 27.3 VM" : "Boot iOS 27.3 VM"}
                      </Text>
                    </View>
                    <Text style={{ fontSize: 11, color: TEXT_MUTED }}>
                      Run standalone ARM64 Mach-O binary:
                    </Text>
                    <Input
                      value={binaryPath()}
                      onChange={(e) => binaryPath.set(e.value)}
                      onSubmit={runBinary}
                      placeholder="/path/to/guest-arm64-macho"
                      style={{
                        height: 28,
                        borderRadius: 7,
                        paddingHorizontal: 8,
                        fontSize: 11,
                        color: TEXT_PRIMARY,
                        backgroundColor: "rgba(255,255,255,0.07)",
                        borderWidth: 1,
                        borderColor: BORDER_SUBTLE,
                      }}
                    />
                    <View
                      role="button"
                      onPress={runBinary}
                      style={{
                        height: 28,
                        borderRadius: 7,
                        backgroundColor: "rgba(255,255,255,0.1)",
                        alignItems: "center",
                        justifyContent: "center",
                      }}
                    >
                      <Text style={{ fontSize: 11, color: TEXT_PRIMARY }}>
                        Run Mach-O Image
                      </Text>
                    </View>
                  </View>
                ) : drawerTab() === "info" ? (
                  <View style={{ gap: 8 }}>
                    {[
                      ["Device", activeDeviceEntry().name],
                      ["Model", activeDeviceEntry().model],
                      [
                        "OS",
                        `${activeDeviceEntry().osName} ${activeDeviceEntry().osVersion}`,
                      ],
                      ["Resolution", `${state().width} × ${state().height}`],
                      ["Status", state().status],
                      ["Frames", String(state().seq)],
                      ["Traps", String(state().traps)],
                      ["TLS Traps", String(state().tlsTraps)],
                      ["Data Dir", activeDeviceEntry().dataDir || "—"],
                      ["Mirror URL", state().baseUrl || "—"],
                    ].map(([k, v]) => (
                      <View
                        style={{
                          flexDirection: "row",
                          justifyContent: "space-between",
                          gap: 8,
                        }}
                      >
                        <Text style={{ fontSize: 11, color: TEXT_MUTED }}>{k}</Text>
                        <Text
                          style={{
                            fontSize: 11,
                            color: TEXT_PRIMARY,
                            flexShrink: 1,
                          }}
                        >
                          {v}
                        </Text>
                      </View>
                    ))}
                    {() =>
                      store().devices.length > 1 ? (
                        <View
                          role="button"
                          onPress={deleteSelectedDevice}
                          style={{
                            height: 28,
                            borderRadius: 7,
                            backgroundColor: "rgba(239,68,68,0.18)",
                            alignItems: "center",
                            justifyContent: "center",
                            marginTop: 8,
                          }}
                        >
                          <Text style={{ fontSize: 11, color: "#fca5a5" }}>
                            Delete Simulator
                          </Text>
                        </View>
                      ) : null
                    }
                  </View>
                ) : (
                  <View style={{ flex: 1, gap: 6 }}>
                    <View style={{ flexDirection: "row", justifyContent: "flex-end" }}>
                      <View
                        role="button"
                        onPress={() =>
                          state.set(parseState(EmulatorNative.clearLogs(), state()))
                        }
                        style={{
                          paddingHorizontal: 8,
                          paddingVertical: 3,
                          borderRadius: 6,
                          backgroundColor: PILL_BG,
                        }}
                      >
                        <Text style={{ fontSize: 10.5, color: TEXT_MUTED }}>Clear</Text>
                      </View>
                    </View>
                    <Scroll style={{ flex: 1 }}>
                      {() => {
                        const lines = state().consoleLines;
                        if (!lines.length) {
                          return (
                            <Text style={{ fontSize: 11, color: TEXT_MUTED }}>
                              No logs yet. Click the Play button in the toolbar to boot iOS 27.3.
                            </Text>
                          );
                        }
                        return lines.map((line) => (
                          <Text
                            style={{
                              fontSize: 10.5,
                              color: "#cbd5e1",
                              marginBottom: 3,
                              fontFamily: "Menlo",
                            }}
                          >
                            {line}
                          </Text>
                        ));
                      }}
                    </Scroll>
                  </View>
                )}
              </View>
            ) : null
          }
        </View>
      </View>
    </View>
  );
}

mount(() => (
  <Window
    id="main"
    title="Harmonios Emulator"
    titleBar={{ style: "hidden", height: 46 }}
    defaultSize={{ width: 1060, height: 740 }}
    minSize={{ width: 780, height: 540 }}
  >
    {App}
  </Window>
));
