import type { GestureResponderEvent } from "nsh";
import {
  Canvas,
  Image,
  Scroll,
  Text,
  View,
  cleanup,
  colorScheme,
  computed,
  effect,
  mount,
  setColorScheme,
  signal,
} from "nsh";
import { Dialog, Input, Select, Slider, Switch } from "nsh/base";
import { Window } from "nsh/desktop";
import { EmulatorNative } from "harmonios-emulator-native";

type DeviceProfile = "iphone" | "duo" | "watch";
type DuoFoldMode = "folded" | "half" | "unfolded";
type InspectorTab = "none" | "settings" | "logs" | "info";
type InfoSubTab = "info" | "apps" | "profiles";
type AppearanceMode = "light" | "dark" | "system";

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

interface DeviceRecord {
  id: string;
  udid: string;
  name: string;
  model: string;
  profile: string;
  osVersion: string;
  osName: string;
  duoUnfolded: boolean;
  available: boolean;
  dataDir: string;
  createdAt: number;
}

interface DeviceStoreData {
  selectedId: string;
  devices: DeviceRecord[];
}

interface DragState {
  startLx: number;
  startLy: number;
  startTs: number;
}

interface Palette {
  isDark: boolean;
  appBg: string;
  sidebarBg: string;
  sidebarBorder: string;
  stageBg: string;
  inspectorBg: string;
  pillBg: string;
  pillBorder: string;
  pillActiveBg: string;
  pillActiveText: string;
  inputBg: string;
  inputBorder: string;
  cardBg: string;
  cardBorder: string;
  divider: string;
  menuBg: string;
  menuBorder: string;
  textPrimary: string;
  textSecondary: string;
  textMuted: string;
  accent: string;
  selectedRowBg: string;
  selectedRowText: string;
  selectedRowSub: string;
  selectedBadgeBg: string;
  badgeBg: string;
  danger: string;
  bezelOuter: string;
  bezelInner: string;
  bezelButton: string;
}

function getPalette(isDark: boolean): Palette {
  if (isDark) {
    return {
      isDark: true,
      appBg: "#1E1F29",
      sidebarBg: "#252634",
      sidebarBorder: "#323446",
      stageBg: "#1C1D26",
      inspectorBg: "#232432",
      pillBg: "#2C2E3E",
      pillBorder: "#3A3D52",
      pillActiveBg: "#0A84FF",
      pillActiveText: "#FFFFFF",
      inputBg: "#1D1E2A",
      inputBorder: "#383A4E",
      cardBg: "#2B2C3C",
      cardBorder: "#3A3C50",
      divider: "#343648",
      menuBg: "#2A2B3B",
      menuBorder: "#40435A",
      textPrimary: "#F2F3F7",
      textSecondary: "#B4B7C9",
      textMuted: "#7E829A",
      accent: "#0A84FF",
      selectedRowBg: "#393B4E",
      selectedRowText: "#FFFFFF",
      selectedRowSub: "#B9BCD0",
      selectedBadgeBg: "#3D4F78",
      badgeBg: "#323446",
      danger: "#FF453A",
      bezelOuter: "#3A3C4A",
      bezelInner: "#000000",
      bezelButton: "#4A4D5E",
    };
  }
  return {
    isDark: false,
    appBg: "#FFFFFF",
    sidebarBg: "#F3F3F5",
    sidebarBorder: "#E2E2E6",
    stageBg: "#FFFFFF",
    inspectorBg: "#F5F5F7",
    pillBg: "#FFFFFF",
    pillBorder: "#E0E0E5",
    pillActiveBg: "#007AFF",
    pillActiveText: "#FFFFFF",
    inputBg: "#ECECEF",
    inputBorder: "#DCDCE2",
    cardBg: "#EAEAEF",
    cardBorder: "#DFDFE6",
    divider: "#DCDCE3",
    menuBg: "#FFFFFF",
    menuBorder: "#D8D8DF",
    textPrimary: "#1D1D1F",
    textSecondary: "#636366",
    textMuted: "#8E8E93",
    accent: "#007AFF",
    selectedRowBg: "#007AFF",
    selectedRowText: "#FFFFFF",
    selectedRowSub: "rgba(255, 255, 255, 0.85)",
    selectedBadgeBg: "rgba(255, 255, 255, 0.22)",
    badgeBg: "#E5E5EA",
    danger: "#FF3B30",
    bezelOuter: "#2C2C2E",
    bezelInner: "#000000",
    bezelButton: "#3A3A3C",
  };
}

const DEFAULT_STATE: SessionState = {
  profile: "duo",
  duoUnfolded: true,
  booting: false,
  deviceName: "iPhone Duo",
  width: 1744,
  height: 2340,
  previewWidth: 872,
  previewHeight: 1170,
  seq: 0,
  bytes: 0,
  baseUrl: "",
  status: "Idle",
  imagePath: "",
  traps: 0,
  tlsTraps: 0,
  pacStripped: 0,
  elapsedMs: 0,
  returned: null,
  consoleLines: [],
  lastEvent: "",
};

const DEFAULT_STORE: DeviceStoreData = {
  selectedId: "",
  devices: [],
};

const OS_VERSION_ITEMS = [
  { value: "27.3", title: "iOS 27.3" },
  { value: "27.2.1", title: "iOS 27.2.1" },
  { value: "26.6.2", title: "watchOS 26.6.2" },
];

const MODEL_ITEMS = [
  { value: "iPhone 18 Pro", title: "iPhone 18 Pro" },
  { value: "iPhone 16 Pro", title: "iPhone 16 Pro" },
  { value: "iPhone Duo", title: "iPhone Duo" },
  { value: "Apple Watch Series 10", title: "Apple Watch Series 10" },
  { value: "Apple Vision Pro", title: "Apple Vision Pro" },
  { value: "Apple TV 4K", title: "Apple TV 4K" },
];

const APPEARANCE_ITEMS = [
  { value: "light", title: "Light" },
  { value: "dark", title: "Dark" },
  { value: "system", title: "System" },
];

const COLOR_FILTER_ITEMS = [
  { value: "none", title: "None" },
  { value: "grayscale", title: "Grayscale" },
  { value: "protanopia", title: "Red/Green" },
  { value: "deuteranopia", title: "Green/Red" },
  { value: "tritanopia", title: "Blue/Yellow" },
];

const AUDIO_OUTPUT_ITEMS = [
  { value: "system", title: "System" },
  { value: "builtin", title: "Built-in Output" },
  { value: "none", title: "None" },
];

const AUDIO_INPUT_ITEMS = [
  { value: "system", title: "System" },
  { value: "builtin", title: "Built-in Mic" },
  { value: "none", title: "None" },
];

function parseState(raw: string, fallback: SessionState): SessionState {
  try {
    const obj = JSON.parse(raw);
    if (obj && typeof obj === "object" && "status" in obj) {
      return { ...fallback, ...obj };
    }
  } catch {}
  return fallback;
}

function parseStore(raw: string, fallback: DeviceStoreData): DeviceStoreData {
  try {
    const obj = JSON.parse(raw);
    if (obj && Array.isArray(obj.devices)) {
      return obj as DeviceStoreData;
    }
  } catch {}
  return fallback;
}

function shortUdid(udid: string): string {
  if (!udid || udid.length <= 22) return udid || "—";
  return `${udid.slice(0, 10)}...${udid.slice(-10)}`;
}

function profileForModel(model: string): DeviceProfile {
  const m = model.toLowerCase();
  if (m.includes("duo") || m.includes("ipad")) return "duo";
  if (m.includes("watch")) return "watch";
  return "iphone";
}

function DeviceKindGlyph(props: { kind: string; color: string; size?: number }) {
  const size = props.size ?? 16;
  return (
    <Canvas
      style={{ width: size, height: size }}
      draw={(ctx, sz) => {
        const w = sz.width;
        const h = sz.height;
        ctx.clearRect(0, 0, w, h);
        ctx.strokeStyle = props.color;
        ctx.fillStyle = props.color;
        ctx.lineWidth = 1.4;
        if (props.kind === "watch") {
          ctx.strokeRect(w * 0.28, h * 0.24, w * 0.44, h * 0.52);
          ctx.fillRect(w * 0.36, h * 0.08, w * 0.28, h * 0.14);
          ctx.fillRect(w * 0.36, h * 0.78, w * 0.28, h * 0.14);
        } else if (props.kind === "duo") {
          ctx.strokeRect(w * 0.14, h * 0.14, w * 0.72, h * 0.72);
          ctx.beginPath();
          ctx.moveTo(w * 0.5, h * 0.14);
          ctx.lineTo(w * 0.5, h * 0.86);
          ctx.stroke();
        } else {
          ctx.strokeRect(w * 0.25, h * 0.1, w * 0.5, h * 0.8);
          ctx.fillRect(w * 0.4, h * 0.17, w * 0.2, h * 0.06);
        }
      }}
    />
  );
}

function AppleBootSplash(props: {
  progress: number;
  stageText: string;
  booting: boolean;
}) {
  return (
    <View
      style={{
        flex: 1,
        backgroundColor: "#000000",
        alignItems: "center",
        justifyContent: "center",
        padding: 24,
      }}
    >
      <Canvas
        style={{ width: 72, height: 84, marginBottom: 26 }}
        draw={(ctx, sz) => {
          const w = sz.width;
          const h = sz.height;
          ctx.clearRect(0, 0, w, h);
          ctx.fillStyle = "#FFFFFF";
          ctx.beginPath();
          ctx.ellipse(w * 0.56, h * 0.14, w * 0.11, h * 0.08, -0.65, 0, Math.PI * 2);
          ctx.fill();
          ctx.beginPath();
          ctx.ellipse(w * 0.38, h * 0.56, w * 0.25, h * 0.3, -0.14, 0, Math.PI * 2);
          ctx.fill();
          ctx.beginPath();
          ctx.ellipse(w * 0.62, h * 0.56, w * 0.25, h * 0.3, 0.14, 0, Math.PI * 2);
          ctx.fill();
          ctx.fillStyle = "#000000";
          ctx.beginPath();
          ctx.arc(w * 0.5, h * 0.25, w * 0.1, 0, Math.PI * 2);
          ctx.fill();
          ctx.beginPath();
          ctx.arc(w * 0.5, h * 0.88, w * 0.09, 0, Math.PI * 2);
          ctx.fill();
          ctx.beginPath();
          ctx.arc(w * 0.86, h * 0.5, w * 0.17, 0, Math.PI * 2);
          ctx.fill();
        }}
      />
      {props.booting ? (
        <View style={{ alignItems: "center", width: 200 }}>
          <View
            style={{
              width: 180,
              height: 4,
              borderRadius: 2,
              backgroundColor: "rgba(255,255,255,0.22)",
              overflow: "hidden",
            }}
          >
            <View
              style={{
                width: Math.max(14, Math.min(180, Math.round(props.progress * 180))),
                height: 4,
                borderRadius: 2,
                backgroundColor: "#FFFFFF",
              }}
            />
          </View>
          <Text
            style={{
              marginTop: 12,
              fontSize: 11,
              color: "rgba(255,255,255,0.55)",
              textAlign: "center",
            }}
          >
            {props.stageText || "Booting iOS 27.3..."}
          </Text>
        </View>
      ) : (
        <Text
          style={{
            fontSize: 12,
            color: "rgba(255,255,255,0.45)",
            textAlign: "center",
          }}
        >
          Click ▶ to boot simulator
        </Text>
      )}
    </View>
  );
}

function PillIconBtn(props: {
  label: string;
  active?: boolean;
  accentBg?: string;
  palette: Palette;
  onPress: () => void;
  width?: number;
}) {
  return (
    <View
      onPress={props.onPress}
      style={{
        width: props.width ?? 28,
        height: 24,
        borderRadius: 12,
        alignItems: "center",
        justifyContent: "center",
        backgroundColor: props.active
          ? props.palette.pillActiveBg
          : props.accentBg
          ? props.accentBg
          : "transparent",
      }}
    >
      <Text
        style={{
          fontSize: 13,
          fontWeight: "600",
          color: props.active
            ? props.palette.pillActiveText
            : props.palette.textPrimary,
        }}
      >
        {props.label}
      </Text>
    </View>
  );
}

function SettingRow(props: {
  palette: Palette;
  icon: string;
  label: string;
  isLast?: boolean;
  children: any;
}) {
  return (
    <View
      style={{
        flexDirection: "row",
        alignItems: "center",
        justifyContent: "space-between",
        paddingHorizontal: 12,
        paddingVertical: 9,
        borderBottomWidth: props.isLast ? 0 : 1,
        borderBottomColor: props.palette.divider,
        gap: 10,
      }}
    >
      <View style={{ flexDirection: "row", alignItems: "center", gap: 8 }}>
        <Text
          style={{
            fontSize: 13,
            color: props.palette.textSecondary,
            width: 18,
            textAlign: "center",
          }}
        >
          {props.icon}
        </Text>
        <Text style={{ fontSize: 13, color: props.palette.textPrimary }}>
          {props.label}
        </Text>
      </View>
      <View
        style={{
          flexDirection: "row",
          alignItems: "center",
          justifyContent: "flex-end",
          flex: 1,
        }}
      >
        {props.children}
      </View>
    </View>
  );
}

function App() {
  // Appearance
  const appearance = signal<AppearanceMode>("light");
  const palette = computed<Palette>(() => {
    const mode = appearance();
    const dark = mode === "dark" || (mode === "system" && colorScheme() === "dark");
    return getPalette(dark);
  });

  effect(() => {
    try {
      setColorScheme(appearance());
    } catch {}
  });

  // Native state & persistent store
  const state = signal<SessionState>(
    parseState(EmulatorNative.getState(), DEFAULT_STATE)
  );
  const store = signal<DeviceStoreData>(
    parseStore(EmulatorNative.listDevices(), DEFAULT_STORE)
  );

  // Layout & controls
  const sidebarOpen = signal(true);
  const compactMode = signal(false);
  const inspectorTab = signal<InspectorTab>("none");
  const infoSubTab = signal<InfoSubTab>("info");
  const searchQuery = signal("");
  const availableOnlyFilter = signal(false);
  const zoomScale = signal(1.0);
  const landscape = signal(false);
  const duoFoldMode = signal<DuoFoldMode>("unfolded");
  const recording = signal(false);
  const toastMsg = signal("");
  const screenBox = signal({ width: 320, height: 640 });
  const drag = signal<DragState | null>(null);

  // Menus & Dialogs
  const showAddMenu = signal(false);
  const showMoreMenu = signal(false);
  const showCreateDialog = signal(false);
  const newName = signal("iPhone 18 Pro");
  const newOsVersion = signal("27.3");
  const newModel = signal("iPhone 18 Pro");

  const showRenameDialog = signal(false);
  const renameText = signal("");
  const showResetDialog = signal(false);
  const showRemoveDialog = signal(false);

  // Settings panel state (Reference Screenshot 4)
  const liquidGlass = signal(55);
  const colorFilter = signal("none");
  const textSize = signal(35);
  const reduceMotionOpt = signal(false);
  const increaseContrast = signal(false);
  const showBorders = signal(false);
  const reduceTransparency = signal(false);
  const voiceOver = signal(false);
  const slowAnimations = signal(false);
  const soundLevel = signal(15);
  const audioOutput = signal("system");
  const audioInput = signal("system");

  let toastTimer: any = null;
  function showToast(msg: string) {
    toastMsg.set(msg);
    if (toastTimer) clearTimeout(toastTimer);
    toastTimer = setTimeout(() => toastMsg.set(""), 2400);
  }

  function refreshState() {
    state.set(parseState(EmulatorNative.getState(), state()));
  }

  function refreshStore() {
    store.set(parseStore(EmulatorNative.listDevices(), store()));
  }

  // Poll native emulator state
  const pollId = setInterval(() => {
    refreshState();
  }, 450);
  cleanup(() => clearInterval(pollId));

  const selectedDevice = computed<DeviceRecord | null>(() => {
    const s = store();
    return (
      s.devices.find((d) => d.id === s.selectedId) ??
      s.devices.find((d) => d.available) ??
      s.devices[0] ??
      null
    );
  });

  const filteredDevices = computed<DeviceRecord[]>(() => {
    const q = searchQuery().trim().toLowerCase();
    const onlyAvail = availableOnlyFilter();
    return store().devices.filter((d) => {
      if (onlyAvail && !d.available) return false;
      if (!q) return true;
      return (
        d.name.toLowerCase().includes(q) ||
        d.model.toLowerCase().includes(q) ||
        d.osVersion.toLowerCase().includes(q)
      );
    });
  });

  const availableDevices = computed(() =>
    filteredDevices().filter((d) => d.available)
  );
  const unavailableDevices = computed(() =>
    filteredDevices().filter((d) => !d.available)
  );

  function handleSelectDevice(dev: DeviceRecord) {
    showAddMenu.set(false);
    showMoreMenu.set(false);
    store.set(parseStore(EmulatorNative.selectDevice(dev.id), store()));
    refreshState();
  }

  function handleBootOrStop() {
    showMoreMenu.set(false);
    const dev = selectedDevice();
    if (!dev) return;
    if (state().booting) {
      state.set(parseState(EmulatorNative.stopIos(), state()));
      showToast(`Shut down ${dev.name}`);
    } else {
      store.set(parseStore(EmulatorNative.selectDevice(dev.id), store()));
      state.set(parseState(EmulatorNative.bootIos(), state()));
      showToast(`Booting ${dev.name}...`);
    }
  }

  function handleRestart() {
    showMoreMenu.set(false);
    const dev = selectedDevice();
    if (!dev) return;
    state.set(parseState(EmulatorNative.stopIos(), state()));
    setTimeout(() => {
      store.set(parseStore(EmulatorNative.selectDevice(dev.id), store()));
      state.set(parseState(EmulatorNative.bootIos(), state()));
    }, 300);
    showToast(`Restarting ${dev.name}...`);
  }

  function openCreateWithModel(model: string, osVer = "27.3") {
    showAddMenu.set(false);
    newName.set(model);
    newModel.set(model);
    newOsVersion.set(osVer);
    showCreateDialog.set(true);
  }

  function handleCreateSubmit() {
    const model = newModel();
    const name = newName().trim() || model;
    const profile = profileForModel(model);
    const raw = EmulatorNative.createDevice(name, profile, model, newOsVersion());
    store.set(parseStore(raw, store()));
    refreshState();
    showCreateDialog.set(false);
    showToast(`Created ${name}`);
  }

  function handleRenameSubmit() {
    const dev = selectedDevice();
    const trimmed = renameText().trim();
    if (!dev || !trimmed) return;
    store.set(parseStore(EmulatorNative.renameDevice(dev.id, trimmed), store()));
    showRenameDialog.set(false);
    showToast(`Renamed to ${trimmed}`);
  }

  function handleResetConfirm() {
    const dev = selectedDevice();
    if (!dev) return;
    store.set(parseStore(EmulatorNative.resetDevice(dev.id), store()));
    showResetDialog.set(false);
    showToast(`Reset ${dev.name} content & settings`);
  }

  function handleRemoveConfirm() {
    const dev = selectedDevice();
    if (!dev) return;
    store.set(parseStore(EmulatorNative.deleteDevice(dev.id), store()));
    showRemoveDialog.set(false);
    showToast(`Removed ${dev.name}`);
  }

  function handleShowInFinder() {
    showMoreMenu.set(false);
    const dev = selectedDevice();
    if (!dev) return;
    EmulatorNative.showInFinder(dev.id);
    showToast("Opened data directory in Finder");
  }

  function handleToggleVisibility() {
    const dev = selectedDevice();
    if (!dev) return;
    store.set(
      parseStore(EmulatorNative.setDeviceAvailable(dev.id, !dev.available), store())
    );
    showToast(
      dev.available
        ? `Moved ${dev.name} to Unavailable`
        : `Moved ${dev.name} to Available`
    );
  }

  const bezelMetrics = computed(() => {
    const dev = selectedDevice();
    const kind = dev?.profile ?? "iphone";
    let baseW = 282;
    let baseH = 594;
    let radius = 44;

    if (kind === "duo") {
      const fm = duoFoldMode();
      if (fm === "folded") {
        baseW = 276;
        baseH = 576;
        radius = 40;
      } else if (fm === "half") {
        baseW = 456;
        baseH = 416;
        radius = 34;
      } else {
        baseW = 532;
        baseH = 396;
        radius = 36;
      }
    } else if (kind === "watch") {
      baseW = 216;
      baseH = 262;
      radius = 50;
    }

    if (landscape()) {
      const tmp = baseW;
      baseW = baseH;
      baseH = tmp;
    }

    const z = zoomScale();
    return {
      width: Math.round(baseW * z),
      height: Math.round(baseH * z),
      radius: Math.round(radius * z),
      kind,
    };
  });

  const bootProgress = computed(() => {
    const st = state();
    if (!st.booting) return 0;
    if (st.seq > 0) return 1;
    const sec = Math.max(1, st.elapsedMs / 1000);
    return Math.min(0.88, 0.14 + (1 - Math.exp(-sec / 45)) * 0.74);
  });

  function mapToDevicePoint(lx: number, ly: number) {
    const box = screenBox();
    const st = state();
    const nx = Math.max(0, Math.min(1, lx / Math.max(1, box.width)));
    const ny = Math.max(0, Math.min(1, ly / Math.max(1, box.height)));
    return {
      devX: Math.round(nx * st.width),
      devY: Math.round(ny * st.height),
    };
  }

  function handleResponderGrant(e: GestureResponderEvent) {
    const lx = (e as any)?.nativeEvent?.locationX ?? 0;
    const ly = (e as any)?.nativeEvent?.locationY ?? 0;
    drag.set({ startLx: lx, startLy: ly, startTs: Date.now() });
  }

  function handleResponderRelease(e: GestureResponderEvent) {
    const d = drag();
    drag.set(null);
    if (!d || !state().booting) return;
    const lx = (e as any)?.nativeEvent?.locationX ?? d.startLx;
    const ly = (e as any)?.nativeEvent?.locationY ?? d.startLy;
    const dist = Math.hypot(lx - d.startLx, ly - d.startLy);
    const dt = Date.now() - d.startTs;
    const p1 = mapToDevicePoint(d.startLx, d.startLy);
    const p2 = mapToDevicePoint(lx, ly);
    if (dist > 14) {
      state.set(
        parseState(
          EmulatorNative.sendSwipe(
            p1.devX,
            p1.devY,
            p2.devX,
            p2.devY,
            Math.max(120, Math.min(600, dt))
          ),
          state()
        )
      );
    } else if (dt > 500) {
      state.set(
        parseState(EmulatorNative.sendLongPress(p2.devX, p2.devY), state())
      );
    } else {
      state.set(parseState(EmulatorNative.sendTap(p2.devX, p2.devY), state()));
    }
  }

  function renderDeviceRow(dev: DeviceRecord, dimmed: boolean) {
    const pal = palette();
    const isSel = selectedDevice()?.id === dev.id;
    return (
      <View
        onPress={() => handleSelectDevice(dev)}
        style={{
          flexDirection: "row",
          alignItems: "center",
          paddingHorizontal: 10,
          paddingVertical: 8,
          borderRadius: 10,
          marginBottom: 3,
          backgroundColor: isSel ? pal.selectedRowBg : "transparent",
          opacity: dimmed && !isSel ? 0.6 : 1,
          gap: 10,
        }}
      >
        <View
          style={{
            width: 32,
            height: 32,
            borderRadius: 16,
            backgroundColor: isSel ? pal.selectedBadgeBg : pal.badgeBg,
            alignItems: "center",
            justifyContent: "center",
          }}
        >
          <DeviceKindGlyph
            kind={dev.profile}
            color={isSel ? pal.selectedRowText : pal.textSecondary}
            size={16}
          />
        </View>
        <View style={{ flex: 1 }}>
          <Text
            style={{
              fontSize: 13,
              fontWeight: "600",
              color: isSel ? pal.selectedRowText : pal.textPrimary,
            }}
          >
            {dev.name}
          </Text>
          <Text
            style={{
              fontSize: 11,
              color: isSel ? pal.selectedRowSub : pal.textMuted,
              marginTop: 1,
            }}
          >
            {dev.model}
          </Text>
        </View>
        <Text
          style={{
            fontSize: 12,
            color: isSel ? pal.selectedRowSub : pal.textMuted,
          }}
        >
          {dev.osVersion}
        </Text>
      </View>
    );
  }

  return (
    <Window id="main" title="Harmonios Emulator">
      {() => {
        const pal = palette();
        const st = state();
        const dev = selectedDevice();
        const metrics = bezelMetrics();
        const showSidebar = !compactMode() && sidebarOpen();
        const showInspector = !compactMode() && inspectorTab() !== "none";
        const hasLiveFrame = st.seq > 0 && st.baseUrl.length > 0;
        const liveUrl = hasLiveFrame ? `${st.baseUrl}/frame.png?seq=${st.seq}` : "";

        const pillStyle = {
          flexDirection: "row" as const,
          alignItems: "center" as const,
          backgroundColor: pal.pillBg,
          borderWidth: 1,
          borderColor: pal.pillBorder,
          borderRadius: 18,
          paddingHorizontal: 5,
          height: 32,
          gap: 2,
        };

        return (
          <View
            style={{
              flex: 1,
              flexDirection: "row",
              backgroundColor: pal.appBg,
            }}
          >
            {/* LEFT SIDEBAR */}
            {showSidebar && (
              <View
                style={{
                  width: 248,
                  backgroundColor: pal.sidebarBg,
                  borderRightWidth: 1,
                  borderRightColor: pal.sidebarBorder,
                  paddingTop: 12,
                  paddingHorizontal: 12,
                  paddingBottom: 12,
                }}
              >
                {/* Sidebar Header Pills */}
                <View
                  style={{
                    flexDirection: "row",
                    alignItems: "center",
                    justifyContent: "flex-end",
                    gap: 8,
                    marginBottom: 12,
                  }}
                >
                  <View style={pillStyle}>
                    <PillIconBtn
                      label="+"
                      palette={pal}
                      active={showAddMenu()}
                      onPress={() => {
                        showMoreMenu.set(false);
                        showAddMenu.set(!showAddMenu());
                      }}
                    />
                    <PillIconBtn
                      label="☰"
                      palette={pal}
                      active={availableOnlyFilter()}
                      onPress={() => availableOnlyFilter.set(!availableOnlyFilter())}
                    />
                  </View>
                  <View style={pillStyle}>
                    <PillIconBtn
                      label="◧"
                      palette={pal}
                      onPress={() => sidebarOpen.set(false)}
                    />
                  </View>
                </View>

                {/* Search Box */}
                <View
                  style={{
                    flexDirection: "row",
                    alignItems: "center",
                    backgroundColor: pal.inputBg,
                    borderWidth: 1,
                    borderColor: pal.inputBorder,
                    borderRadius: 16,
                    paddingHorizontal: 10,
                    height: 30,
                    marginBottom: 14,
                    gap: 6,
                  }}
                >
                  <Text style={{ fontSize: 12, color: pal.textMuted }}>🔍</Text>
                  <Input
                    value={searchQuery()}
                    placeholder="Search"
                    onChange={(e: any) =>
                      searchQuery.set(
                        typeof e === "string" ? e : e?.value ?? e?.text ?? ""
                      )
                    }
                    style={{
                      flex: 1,
                      fontSize: 13,
                      color: pal.textPrimary,
                      backgroundColor: "transparent",
                      borderWidth: 0,
                    }}
                  />
                </View>

                {/* Device List */}
                <Scroll style={{ flex: 1 }}>
                  <Text
                    style={{
                      fontSize: 11,
                      fontWeight: "600",
                      color: pal.textMuted,
                      marginBottom: 6,
                      paddingHorizontal: 6,
                    }}
                  >
                    Available
                  </Text>
                  {availableDevices().map((d) => renderDeviceRow(d, false))}

                  <Text
                    style={{
                      fontSize: 11,
                      fontWeight: "600",
                      color: pal.textMuted,
                      marginTop: 14,
                      marginBottom: 6,
                      paddingHorizontal: 6,
                    }}
                  >
                    Unavailable
                  </Text>
                  {unavailableDevices().length === 0 ? (
                    <Text
                      style={{
                        fontSize: 12,
                        color: pal.textMuted,
                        paddingHorizontal: 8,
                        opacity: 0.7,
                      }}
                    >
                      None
                    </Text>
                  ) : (
                    unavailableDevices().map((d) => renderDeviceRow(d, true))
                  )}
                </Scroll>
              </View>
            )}

            {/* CENTER STAGE */}
            <View
              style={{
                flex: 1,
                backgroundColor: pal.stageBg,
                flexDirection: "column",
              }}
            >
              {/* Top Toolbar */}
              <View
                style={{
                  height: 54,
                  flexDirection: "row",
                  alignItems: "center",
                  justifyContent: "space-between",
                  paddingHorizontal: 16,
                }}
              >
                <View style={{ flexDirection: "row", alignItems: "center", gap: 10 }}>
                  {!compactMode() && !sidebarOpen() && (
                    <View style={pillStyle}>
                      <PillIconBtn
                        label="◧"
                        palette={pal}
                        onPress={() => sidebarOpen.set(true)}
                      />
                    </View>
                  )}
                  <View>
                    <Text
                      style={{
                        fontSize: 14,
                        fontWeight: "700",
                        color: pal.textPrimary,
                      }}
                    >
                      {dev?.name ?? "No Simulator"}
                    </Text>
                    <Text style={{ fontSize: 11, color: pal.textMuted }}>
                      {dev ? `${dev.osName} ${dev.osVersion}` : "iOS 27.3"}
                      {st.booting ? " · Running" : ""}
                    </Text>
                  </View>
                </View>

                <View style={{ flexDirection: "row", alignItems: "center", gap: 8 }}>
                  {!compactMode() && (
                    <>
                      <View style={pillStyle}>
                        <PillIconBtn
                          label="⌨"
                          palette={pal}
                          onPress={() => showToast("Hardware keyboard forwarded")}
                        />
                        <PillIconBtn
                          label="⬓"
                          palette={pal}
                          onPress={() => landscape.set(!landscape())}
                        />
                      </View>

                      <View style={pillStyle}>
                        <PillIconBtn
                          label="−"
                          palette={pal}
                          onPress={() =>
                            zoomScale.set(Math.max(0.55, +(zoomScale() - 0.1).toFixed(2)))
                          }
                        />
                        <PillIconBtn
                          label="+"
                          palette={pal}
                          onPress={() =>
                            zoomScale.set(Math.min(1.45, +(zoomScale() + 0.1).toFixed(2)))
                          }
                        />
                      </View>

                      <View style={pillStyle}>
                        <PillIconBtn
                          label={st.booting ? "■" : "▶"}
                          palette={pal}
                          accentBg={
                            st.booting
                              ? "rgba(255,59,48,0.16)"
                              : "rgba(52,199,89,0.18)"
                          }
                          onPress={handleBootOrStop}
                        />
                      </View>
                    </>
                  )}

                  <View style={pillStyle}>
                    <PillIconBtn
                      label={compactMode() ? "↗" : "↙"}
                      palette={pal}
                      active={compactMode()}
                      onPress={() => {
                        showAddMenu.set(false);
                        showMoreMenu.set(false);
                        compactMode.set(!compactMode());
                      }}
                    />
                    <PillIconBtn
                      label="•••"
                      palette={pal}
                      active={showMoreMenu()}
                      width={32}
                      onPress={() => {
                        showAddMenu.set(false);
                        showMoreMenu.set(!showMoreMenu());
                      }}
                    />
                  </View>

                  {!compactMode() && (
                    <View style={pillStyle}>
                      <PillIconBtn
                        label="🎛"
                        palette={pal}
                        active={inspectorTab() === "settings"}
                        onPress={() =>
                          inspectorTab.set(
                            inspectorTab() === "settings" ? "none" : "settings"
                          )
                        }
                      />
                      <PillIconBtn
                        label="📄"
                        palette={pal}
                        active={inspectorTab() === "logs"}
                        onPress={() =>
                          inspectorTab.set(
                            inspectorTab() === "logs" ? "none" : "logs"
                          )
                        }
                      />
                      <PillIconBtn
                        label="ℹ"
                        palette={pal}
                        active={inspectorTab() === "info"}
                        onPress={() =>
                          inspectorTab.set(
                            inspectorTab() === "info" ? "none" : "info"
                          )
                        }
                      />
                    </View>
                  )}
                </View>
              </View>

              {/* Device Bezel Stage */}
              <View
                style={{
                  flex: 1,
                  alignItems: "center",
                  justifyContent: "center",
                  padding: 16,
                }}
              >
                <View style={{ flexDirection: "row", alignItems: "center" }}>
                  {(metrics.kind === "iphone" || metrics.kind === "duo") && (
                    <View style={{ marginRight: -1, gap: 8 }}>
                      <View
                        style={{
                          width: 3,
                          height: 18,
                          borderRadius: 2,
                          backgroundColor: pal.bezelButton,
                          marginBottom: 8,
                        }}
                      />
                      <View
                        style={{
                          width: 3,
                          height: 34,
                          borderRadius: 2,
                          backgroundColor: pal.bezelButton,
                        }}
                      />
                      <View
                        style={{
                          width: 3,
                          height: 34,
                          borderRadius: 2,
                          backgroundColor: pal.bezelButton,
                        }}
                      />
                    </View>
                  )}

                  <View
                    style={{
                      width: metrics.width,
                      height: metrics.height,
                      borderRadius: metrics.radius,
                      backgroundColor: pal.bezelInner,
                      borderWidth: 6,
                      borderColor: pal.bezelOuter,
                      overflow: "hidden",
                    }}
                  >
                    <View
                      onStartShouldSetResponder={() => true}
                      onResponderGrant={handleResponderGrant}
                      onResponderRelease={handleResponderRelease}
                      onLayout={(e: any) => {
                        const layout = e?.nativeEvent?.layout ?? e;
                        if (layout?.width && layout?.height) {
                          screenBox.set({
                            width: layout.width,
                            height: layout.height,
                          });
                        }
                      }}
                      style={{ flex: 1, backgroundColor: "#000000" }}
                    >
                      {hasLiveFrame ? (
                        <Image
                          src={liveUrl}
                          fadeDuration={0}
                          style={{ width: "100%", height: "100%" }}
                        />
                      ) : (
                        <AppleBootSplash
                          progress={bootProgress()}
                          stageText={st.status}
                          booting={st.booting}
                        />
                      )}
                    </View>
                  </View>

                  {(metrics.kind === "iphone" || metrics.kind === "duo") && (
                    <View style={{ marginLeft: -1 }}>
                      <View
                        style={{
                          width: 3,
                          height: 54,
                          borderRadius: 2,
                          backgroundColor: pal.bezelButton,
                        }}
                      />
                    </View>
                  )}
                </View>
              </View>

              {/* Bottom Control Bar */}
              <View
                style={{
                  height: 56,
                  flexDirection: "row",
                  alignItems: "center",
                  justifyContent: "center",
                  gap: 10,
                  paddingBottom: 10,
                }}
              >
                <View style={pillStyle}>
                  <PillIconBtn
                    label="⊞"
                    palette={pal}
                    onPress={() => {
                      EmulatorNative.sendKey("HOME");
                      showToast("Home");
                    }}
                  />
                  <PillIconBtn
                    label="⛶"
                    palette={pal}
                    onPress={() => showToast("Screenshot saved")}
                  />
                  <PillIconBtn
                    label={recording() ? "⏹" : "⏺"}
                    palette={pal}
                    active={recording()}
                    onPress={() => {
                      recording.set(!recording());
                      showToast(
                        recording() ? "Recording screen..." : "Recording stopped"
                      );
                    }}
                  />
                </View>

                <View style={pillStyle}>
                  <PillIconBtn
                    label="↻"
                    palette={pal}
                    active={landscape()}
                    onPress={() => landscape.set(!landscape())}
                  />
                  {dev?.profile === "duo" && (
                    <>
                      <PillIconBtn
                        label="▯"
                        palette={pal}
                        active={duoFoldMode() === "folded"}
                        onPress={() => {
                          duoFoldMode.set("folded");
                          EmulatorNative.setDuoUnfolded(false);
                        }}
                      />
                      <PillIconBtn
                        label="◫"
                        palette={pal}
                        active={duoFoldMode() === "half"}
                        onPress={() => {
                          duoFoldMode.set("half");
                          EmulatorNative.setDuoUnfolded(true);
                        }}
                      />
                      <PillIconBtn
                        label="▭"
                        palette={pal}
                        active={duoFoldMode() === "unfolded"}
                        onPress={() => {
                          duoFoldMode.set("unfolded");
                          EmulatorNative.setDuoUnfolded(true);
                        }}
                      />
                    </>
                  )}
                </View>
              </View>
            </View>

            {/* RIGHT INSPECTOR PANEL */}
            {showInspector && (
              <View
                style={{
                  width: 288,
                  backgroundColor: pal.inspectorBg,
                  borderLeftWidth: 1,
                  borderLeftColor: pal.sidebarBorder,
                  padding: 12,
                }}
              >
                {inspectorTab() === "settings" && (
                  <Scroll style={{ flex: 1 }}>
                    <View
                      style={{
                        backgroundColor: pal.cardBg,
                        borderRadius: 12,
                        borderWidth: 1,
                        borderColor: pal.cardBorder,
                        overflow: "hidden",
                        marginBottom: 14,
                      }}
                    >
                      <SettingRow palette={pal} icon="◐" label="Appearance">
                        <Select
                          value={appearance()}
                          items={APPEARANCE_ITEMS}
                          onChange={(ev) => {
                            if (ev.value) appearance.set(ev.value as AppearanceMode);
                          }}
                        />
                      </SettingRow>

                      <SettingRow palette={pal} icon="❏" label="Liquid Glass">
                        <View style={{ width: 110 }}>
                          <Slider
                            min={0}
                            max={100}
                            value={liquidGlass()}
                            onChange={(ev) => {
                              if (typeof ev.value === "number")
                                liquidGlass.set(ev.value);
                            }}
                          />
                        </View>
                      </SettingRow>

                      <SettingRow palette={pal} icon="▦" label="Color Filter">
                        <Select
                          value={colorFilter()}
                          items={COLOR_FILTER_ITEMS}
                          onChange={(ev) => {
                            if (ev.value) colorFilter.set(ev.value);
                          }}
                        />
                      </SettingRow>

                      <SettingRow palette={pal} icon="AA" label="Text Size">
                        <View style={{ width: 110 }}>
                          <Slider
                            min={0}
                            max={100}
                            value={textSize()}
                            onChange={(ev) => {
                              if (typeof ev.value === "number")
                                textSize.set(ev.value);
                            }}
                          />
                        </View>
                      </SettingRow>

                      <SettingRow palette={pal} icon="◌" label="Reduce Motion">
                        <Switch
                          checked={reduceMotionOpt()}
                          onChange={(ev) => reduceMotionOpt.set(ev.checked)}
                        />
                      </SettingRow>

                      <SettingRow palette={pal} icon="◑" label="Increase Contrast">
                        <Switch
                          checked={increaseContrast()}
                          onChange={(ev) => increaseContrast.set(ev.checked)}
                        />
                      </SettingRow>

                      <SettingRow palette={pal} icon="▢" label="Show Borders">
                        <Switch
                          checked={showBorders()}
                          onChange={(ev) => showBorders.set(ev.checked)}
                        />
                      </SettingRow>

                      <SettingRow palette={pal} icon="◳" label="Reduce Transparency">
                        <Switch
                          checked={reduceTransparency()}
                          onChange={(ev) => reduceTransparency.set(ev.checked)}
                        />
                      </SettingRow>

                      <SettingRow palette={pal} icon="ⓘ" label="VoiceOver">
                        <Switch
                          checked={voiceOver()}
                          onChange={(ev) => voiceOver.set(ev.checked)}
                        />
                      </SettingRow>

                      <SettingRow
                        palette={pal}
                        icon="🐢"
                        label="Slow Animations"
                        isLast
                      >
                        <Switch
                          checked={slowAnimations()}
                          onChange={(ev) => slowAnimations.set(ev.checked)}
                        />
                      </SettingRow>
                    </View>

                    <View
                      style={{
                        backgroundColor: pal.cardBg,
                        borderRadius: 12,
                        borderWidth: 1,
                        borderColor: pal.cardBorder,
                        overflow: "hidden",
                      }}
                    >
                      <SettingRow palette={pal} icon="🔊" label="Sound">
                        <View style={{ width: 110 }}>
                          <Slider
                            min={0}
                            max={100}
                            value={soundLevel()}
                            onChange={(ev) => {
                              if (typeof ev.value === "number")
                                soundLevel.set(ev.value);
                            }}
                          />
                        </View>
                      </SettingRow>

                      <SettingRow palette={pal} icon="🎧" label="Output">
                        <Select
                          value={audioOutput()}
                          items={AUDIO_OUTPUT_ITEMS}
                          onChange={(ev) => {
                            if (ev.value) audioOutput.set(ev.value);
                          }}
                        />
                      </SettingRow>

                      <SettingRow palette={pal} icon="🎙" label="Input" isLast>
                        <Select
                          value={audioInput()}
                          items={AUDIO_INPUT_ITEMS}
                          onChange={(ev) => {
                            if (ev.value) audioInput.set(ev.value);
                          }}
                        />
                      </SettingRow>
                    </View>
                  </Scroll>
                )}

                {inspectorTab() === "info" && (
                  <Scroll style={{ flex: 1 }}>
                    <View
                      style={{
                        flexDirection: "row",
                        backgroundColor: pal.cardBg,
                        borderRadius: 10,
                        padding: 3,
                        marginBottom: 14,
                        borderWidth: 1,
                        borderColor: pal.cardBorder,
                      }}
                    >
                      {(["info", "apps", "profiles"] as InfoSubTab[]).map((tab) => {
                        const active = infoSubTab() === tab;
                        const label =
                          tab === "info"
                            ? "Info"
                            : tab === "apps"
                            ? "Apps"
                            : "Profiles";
                        return (
                          <View
                            onPress={() => infoSubTab.set(tab)}
                            style={{
                              flex: 1,
                              height: 26,
                              borderRadius: 7,
                              alignItems: "center",
                              justifyContent: "center",
                              backgroundColor: active ? pal.pillBg : "transparent",
                            }}
                          >
                            <Text
                              style={{
                                fontSize: 12,
                                fontWeight: active ? "600" : "500",
                                color: active ? pal.textPrimary : pal.textSecondary,
                              }}
                            >
                              {label}
                            </Text>
                          </View>
                        );
                      })}
                    </View>

                    {infoSubTab() === "info" && dev && (
                      <View>
                        <View
                          style={{
                            backgroundColor: pal.cardBg,
                            borderRadius: 12,
                            borderWidth: 1,
                            borderColor: pal.cardBorder,
                            marginBottom: 12,
                            overflow: "hidden",
                          }}
                        >
                          <View
                            style={{
                              flexDirection: "row",
                              justifyContent: "space-between",
                              paddingHorizontal: 12,
                              paddingVertical: 10,
                              borderBottomWidth: 1,
                              borderBottomColor: pal.divider,
                            }}
                          >
                            <Text
                              style={{
                                fontSize: 13,
                                fontWeight: "600",
                                color: pal.textPrimary,
                              }}
                            >
                              Name
                            </Text>
                            <Text style={{ fontSize: 13, color: pal.textSecondary }}>
                              {dev.name}
                            </Text>
                          </View>
                          <View
                            style={{
                              flexDirection: "row",
                              justifyContent: "space-between",
                              paddingHorizontal: 12,
                              paddingVertical: 10,
                            }}
                          >
                            <Text
                              style={{
                                fontSize: 13,
                                fontWeight: "600",
                                color: pal.textPrimary,
                              }}
                            >
                              OS
                            </Text>
                            <Text style={{ fontSize: 13, color: pal.textSecondary }}>
                              {`${dev.osName} ${dev.osVersion}`}
                            </Text>
                          </View>
                        </View>

                        <View
                          style={{
                            backgroundColor: pal.cardBg,
                            borderRadius: 12,
                            borderWidth: 1,
                            borderColor: pal.cardBorder,
                            marginBottom: 16,
                            overflow: "hidden",
                          }}
                        >
                          <View
                            style={{
                              flexDirection: "row",
                              justifyContent: "space-between",
                              paddingHorizontal: 12,
                              paddingVertical: 10,
                              borderBottomWidth: 1,
                              borderBottomColor: pal.divider,
                            }}
                          >
                            <Text
                              style={{
                                fontSize: 13,
                                fontWeight: "600",
                                color: pal.textPrimary,
                              }}
                            >
                              Model
                            </Text>
                            <Text style={{ fontSize: 13, color: pal.textSecondary }}>
                              {dev.model}
                            </Text>
                          </View>
                          <View
                            style={{
                              flexDirection: "row",
                              justifyContent: "space-between",
                              paddingHorizontal: 12,
                              paddingVertical: 10,
                            }}
                          >
                            <Text
                              style={{
                                fontSize: 13,
                                fontWeight: "600",
                                color: pal.textPrimary,
                              }}
                            >
                              UDID
                            </Text>
                            <Text style={{ fontSize: 12, color: pal.textSecondary }}>
                              {shortUdid(dev.udid)}
                            </Text>
                          </View>
                        </View>

                        <Text
                          style={{
                            fontSize: 12,
                            fontWeight: "600",
                            color: pal.textSecondary,
                            marginBottom: 8,
                            paddingHorizontal: 4,
                          }}
                        >
                          Paired Simulators
                        </Text>
                        <View
                          style={{
                            backgroundColor: pal.cardBg,
                            borderRadius: 12,
                            borderWidth: 1,
                            borderColor: pal.cardBorder,
                            overflow: "hidden",
                            marginBottom: 18,
                          }}
                        >
                          <View
                            style={{
                              height: 108,
                              alignItems: "center",
                              justifyContent: "center",
                              padding: 12,
                            }}
                          >
                            <Text style={{ fontSize: 12, color: pal.textMuted }}>
                              No Paired Watch Simulators
                            </Text>
                          </View>
                          <View
                            style={{
                              flexDirection: "row",
                              borderTopWidth: 1,
                              borderTopColor: pal.divider,
                              paddingHorizontal: 10,
                              height: 28,
                              alignItems: "center",
                              gap: 10,
                            }}
                          >
                            <View
                              onPress={() =>
                                openCreateWithModel("Apple Watch Series 10", "27.3")
                              }
                            >
                              <Text style={{ fontSize: 15, color: pal.textPrimary }}>
                                +
                              </Text>
                            </View>
                            <Text style={{ fontSize: 12, color: pal.divider }}>|</Text>
                            <Text style={{ fontSize: 15, color: pal.textMuted }}>−</Text>
                          </View>
                        </View>

                        <View style={{ alignItems: "center" }}>
                          <View
                            onPress={handleToggleVisibility}
                            style={{
                              backgroundColor: pal.cardBg,
                              borderWidth: 1,
                              borderColor: pal.cardBorder,
                              borderRadius: 14,
                              paddingHorizontal: 16,
                              paddingVertical: 7,
                            }}
                          >
                            <Text
                              style={{
                                fontSize: 12,
                                fontWeight: "500",
                                color: pal.textPrimary,
                              }}
                            >
                              Edit Visibility
                            </Text>
                          </View>
                        </View>
                      </View>
                    )}

                    {infoSubTab() === "apps" && (
                      <View
                        style={{
                          backgroundColor: pal.cardBg,
                          borderRadius: 12,
                          borderWidth: 1,
                          borderColor: pal.cardBorder,
                          overflow: "hidden",
                        }}
                      >
                        {[
                          "SpringBoard",
                          "Settings",
                          "Safari",
                          "Messages",
                          "Photos",
                          "Calendar",
                          "Maps",
                          "Files",
                        ].map((appName, idx, arr) => (
                          <View
                            style={{
                              flexDirection: "row",
                              justifyContent: "space-between",
                              paddingHorizontal: 12,
                              paddingVertical: 9,
                              borderBottomWidth: idx === arr.length - 1 ? 0 : 1,
                              borderBottomColor: pal.divider,
                            }}
                          >
                            <Text style={{ fontSize: 13, color: pal.textPrimary }}>
                              {appName}
                            </Text>
                            <Text style={{ fontSize: 11, color: pal.textMuted }}>
                              System
                            </Text>
                          </View>
                        ))}
                      </View>
                    )}

                    {infoSubTab() === "profiles" && (
                      <View
                        style={{
                          backgroundColor: pal.cardBg,
                          borderRadius: 12,
                          borderWidth: 1,
                          borderColor: pal.cardBorder,
                          padding: 20,
                          alignItems: "center",
                        }}
                      >
                        <Text style={{ fontSize: 12, color: pal.textMuted }}>
                          No Provisioning Profiles Installed
                        </Text>
                      </View>
                    )}
                  </Scroll>
                )}

                {inspectorTab() === "logs" && (
                  <View style={{ flex: 1 }}>
                    <View
                      style={{
                        flexDirection: "row",
                        alignItems: "center",
                        justifyContent: "space-between",
                        marginBottom: 10,
                      }}
                    >
                      <Text
                        style={{
                          fontSize: 13,
                          fontWeight: "600",
                          color: pal.textPrimary,
                        }}
                      >
                        Console ({st.consoleLines.length})
                      </Text>
                      <View
                        onPress={() => {
                          state.set(parseState(EmulatorNative.clearLogs(), state()));
                        }}
                        style={{
                          paddingHorizontal: 10,
                          paddingVertical: 4,
                          borderRadius: 8,
                          backgroundColor: pal.cardBg,
                        }}
                      >
                        <Text style={{ fontSize: 11, color: pal.textSecondary }}>
                          Clear
                        </Text>
                      </View>
                    </View>
                    <Scroll
                      style={{
                        flex: 1,
                        backgroundColor: pal.isDark ? "#15161E" : "#1E1E24",
                        borderRadius: 10,
                        padding: 8,
                      }}
                    >
                      {st.consoleLines.length === 0 ? (
                        <Text style={{ fontSize: 11, color: "#8E92A4" }}>
                          No logs yet. Click ▶ to boot iOS 27.3.
                        </Text>
                      ) : (
                        st.consoleLines.map((line: string) => (
                          <Text
                            style={{
                              fontSize: 10,
                              color: "#D6DAE8",
                              marginBottom: 3,
                            }}
                          >
                            {line}
                          </Text>
                        ))
                      )}
                    </Scroll>
                  </View>
                )}
              </View>
            )}

            {/* "+" SIMULATORS POPOVER MENU (Reference Screenshot 1) */}
            {showAddMenu() && (
              <View
                style={{
                  position: "absolute",
                  top: 48,
                  left: 112,
                  width: 196,
                  backgroundColor: pal.menuBg,
                  borderRadius: 12,
                  borderWidth: 1,
                  borderColor: pal.menuBorder,
                  padding: 6,
                }}
              >
                <Text
                  style={{
                    fontSize: 11,
                    fontWeight: "600",
                    color: pal.textMuted,
                    paddingHorizontal: 10,
                    paddingVertical: 4,
                  }}
                >
                  Simulators
                </Text>
                {[
                  { label: "iPhone...", model: "iPhone 18 Pro", highlight: true },
                  { label: "iPhone Duo...", model: "iPhone Duo", highlight: false },
                  {
                    label: "Apple Watch...",
                    model: "Apple Watch Series 10",
                    highlight: false,
                  },
                  {
                    label: "Apple Vision Pro...",
                    model: "Apple Vision Pro",
                    highlight: false,
                  },
                  { label: "Apple TV...", model: "Apple TV 4K", highlight: false },
                ].map((item) => (
                  <View
                    onPress={() => openCreateWithModel(item.model)}
                    style={{
                      paddingHorizontal: 10,
                      paddingVertical: 6,
                      borderRadius: 7,
                      backgroundColor: item.highlight ? pal.accent : "transparent",
                    }}
                  >
                    <Text
                      style={{
                        fontSize: 13,
                        color: item.highlight ? "#FFFFFF" : pal.textPrimary,
                      }}
                    >
                      {item.label}
                    </Text>
                  </View>
                ))}
                <View
                  style={{
                    height: 1,
                    backgroundColor: pal.divider,
                    marginVertical: 5,
                  }}
                />
                <View
                  onPress={() => {
                    showAddMenu.set(false);
                    showToast("Searching for nearby devices...");
                  }}
                  style={{ paddingHorizontal: 10, paddingVertical: 6, borderRadius: 7 }}
                >
                  <Text style={{ fontSize: 13, color: pal.textPrimary }}>
                    Pair Nearby Device...
                  </Text>
                </View>
              </View>
            )}

            {/* "..." ACTIONS POPOVER MENU (Reference Screenshot 3) */}
            {showMoreMenu() && (
              <View
                style={{
                  position: "absolute",
                  top: 48,
                  right: compactMode() ? 16 : 112,
                  width: 224,
                  backgroundColor: pal.menuBg,
                  borderRadius: 12,
                  borderWidth: 1,
                  borderColor: pal.menuBorder,
                  padding: 6,
                }}
              >
                <View
                  onPress={handleBootOrStop}
                  style={{ paddingHorizontal: 10, paddingVertical: 7, borderRadius: 7 }}
                >
                  <Text style={{ fontSize: 13, color: pal.textPrimary }}>
                    {st.booting ? "Shut Down" : "Boot"}
                  </Text>
                </View>
                <View
                  style={{ height: 1, backgroundColor: pal.divider, marginVertical: 4 }}
                />
                <View
                  onPress={handleRestart}
                  style={{ paddingHorizontal: 10, paddingVertical: 7, borderRadius: 7 }}
                >
                  <Text style={{ fontSize: 13, color: pal.textPrimary }}>Restart</Text>
                </View>
                <View
                  style={{ height: 1, backgroundColor: pal.divider, marginVertical: 4 }}
                />
                <View
                  onPress={handleShowInFinder}
                  style={{ paddingHorizontal: 10, paddingVertical: 7, borderRadius: 7 }}
                >
                  <Text style={{ fontSize: 13, color: pal.textPrimary }}>
                    Show in Finder
                  </Text>
                </View>
                <View
                  onPress={() => {
                    showMoreMenu.set(false);
                    renameText.set(dev?.name ?? "");
                    showRenameDialog.set(true);
                  }}
                  style={{ paddingHorizontal: 10, paddingVertical: 7, borderRadius: 7 }}
                >
                  <Text style={{ fontSize: 13, color: pal.textPrimary }}>Rename...</Text>
                </View>
                <View
                  style={{ height: 1, backgroundColor: pal.divider, marginVertical: 4 }}
                />
                <View style={{ paddingHorizontal: 10, paddingVertical: 7 }}>
                  <Text style={{ fontSize: 13, color: pal.textMuted }}>
                    CarPlay Simulator
                  </Text>
                </View>
                <View
                  style={{ height: 1, backgroundColor: pal.divider, marginVertical: 4 }}
                />
                <View
                  onPress={() => {
                    showMoreMenu.set(false);
                    showResetDialog.set(true);
                  }}
                  style={{ paddingHorizontal: 10, paddingVertical: 7, borderRadius: 7 }}
                >
                  <Text style={{ fontSize: 13, color: pal.textPrimary }}>
                    Reset Content and Settings...
                  </Text>
                </View>
                <View
                  onPress={() => {
                    showMoreMenu.set(false);
                    openCreateWithModel("Apple Watch Series 10", "27.3");
                  }}
                  style={{ paddingHorizontal: 10, paddingVertical: 7, borderRadius: 7 }}
                >
                  <Text style={{ fontSize: 13, color: pal.textPrimary }}>
                    Pair Apple Watch...
                  </Text>
                </View>
                <View
                  style={{ height: 1, backgroundColor: pal.divider, marginVertical: 4 }}
                />
                <View
                  onPress={() => {
                    showMoreMenu.set(false);
                    showRemoveDialog.set(true);
                  }}
                  style={{ paddingHorizontal: 10, paddingVertical: 7, borderRadius: 7 }}
                >
                  <Text style={{ fontSize: 13, color: pal.danger }}>Remove...</Text>
                </View>
              </View>
            )}

            {/* CREATE SIMULATOR DIALOG (Reference Screenshot 2) */}
            <Dialog
              open={showCreateDialog()}
              onClose={() => showCreateDialog.set(false)}
              accessibilityLabel="New Simulator"
            >
              <View
                style={{
                  width: 420,
                  backgroundColor: pal.menuBg,
                  borderRadius: 16,
                  padding: 18,
                  borderWidth: 1,
                  borderColor: pal.menuBorder,
                }}
              >
                <View
                  style={{
                    backgroundColor: pal.cardBg,
                    borderRadius: 12,
                    borderWidth: 1,
                    borderColor: pal.cardBorder,
                    overflow: "hidden",
                    marginBottom: 16,
                  }}
                >
                  <View
                    style={{
                      flexDirection: "row",
                      alignItems: "center",
                      justifyContent: "space-between",
                      paddingHorizontal: 14,
                      paddingVertical: 10,
                      borderBottomWidth: 1,
                      borderBottomColor: pal.divider,
                      gap: 12,
                    }}
                  >
                    <Text style={{ fontSize: 13, color: pal.textPrimary }}>Name:</Text>
                    <Input
                      value={newName()}
                      placeholder="iPhone 18 Pro"
                      onChange={(e: any) =>
                        newName.set(
                          typeof e === "string" ? e : e?.value ?? e?.text ?? ""
                        )
                      }
                      onSubmit={handleCreateSubmit}
                      style={{ width: 220 }}
                    />
                  </View>

                  <View
                    style={{
                      flexDirection: "row",
                      alignItems: "center",
                      justifyContent: "space-between",
                      paddingHorizontal: 14,
                      paddingVertical: 10,
                      borderBottomWidth: 1,
                      borderBottomColor: pal.divider,
                    }}
                  >
                    <Text style={{ fontSize: 13, color: pal.textPrimary }}>
                      OS Version:
                    </Text>
                    <Select
                      value={newOsVersion()}
                      items={OS_VERSION_ITEMS}
                      onChange={(ev) => {
                        if (ev.value) newOsVersion.set(ev.value);
                      }}
                    />
                  </View>

                  <View
                    style={{
                      flexDirection: "row",
                      alignItems: "center",
                      justifyContent: "space-between",
                      paddingHorizontal: 14,
                      paddingVertical: 10,
                    }}
                  >
                    <Text style={{ fontSize: 13, color: pal.textPrimary }}>Model:</Text>
                    <Select
                      value={newModel()}
                      items={MODEL_ITEMS}
                      onChange={(ev) => {
                        if (ev.value) {
                          newModel.set(ev.value);
                          newName.set(ev.value);
                        }
                      }}
                    />
                  </View>
                </View>

                <View
                  style={{ flexDirection: "row", justifyContent: "flex-end", gap: 10 }}
                >
                  <View
                    onPress={() => showCreateDialog.set(false)}
                    style={{
                      paddingHorizontal: 16,
                      paddingVertical: 7,
                      borderRadius: 8,
                      backgroundColor: pal.cardBg,
                      borderWidth: 1,
                      borderColor: pal.cardBorder,
                    }}
                  >
                    <Text style={{ fontSize: 13, color: pal.textPrimary }}>Cancel</Text>
                  </View>
                  <View
                    onPress={handleCreateSubmit}
                    style={{
                      paddingHorizontal: 18,
                      paddingVertical: 7,
                      borderRadius: 8,
                      backgroundColor: pal.accent,
                    }}
                  >
                    <Text style={{ fontSize: 13, fontWeight: "600", color: "#FFFFFF" }}>
                      Create
                    </Text>
                  </View>
                </View>
              </View>
            </Dialog>

            {/* RENAME DIALOG */}
            <Dialog
              open={showRenameDialog()}
              onClose={() => showRenameDialog.set(false)}
              accessibilityLabel="Rename Simulator"
            >
              <View
                style={{
                  width: 340,
                  backgroundColor: pal.menuBg,
                  borderRadius: 16,
                  padding: 18,
                  borderWidth: 1,
                  borderColor: pal.menuBorder,
                  gap: 14,
                }}
              >
                <Text
                  style={{ fontSize: 14, fontWeight: "600", color: pal.textPrimary }}
                >
                  Rename Simulator
                </Text>
                <Input
                  value={renameText()}
                  placeholder="Simulator name"
                  onChange={(e: any) =>
                    renameText.set(
                      typeof e === "string" ? e : e?.value ?? e?.text ?? ""
                    )
                  }
                  onSubmit={handleRenameSubmit}
                />
                <View
                  style={{ flexDirection: "row", justifyContent: "flex-end", gap: 10 }}
                >
                  <View
                    onPress={() => showRenameDialog.set(false)}
                    style={{
                      paddingHorizontal: 14,
                      paddingVertical: 7,
                      borderRadius: 8,
                      backgroundColor: pal.cardBg,
                    }}
                  >
                    <Text style={{ fontSize: 13, color: pal.textPrimary }}>Cancel</Text>
                  </View>
                  <View
                    onPress={handleRenameSubmit}
                    style={{
                      paddingHorizontal: 16,
                      paddingVertical: 7,
                      borderRadius: 8,
                      backgroundColor: pal.accent,
                    }}
                  >
                    <Text style={{ fontSize: 13, fontWeight: "600", color: "#FFFFFF" }}>
                      Rename
                    </Text>
                  </View>
                </View>
              </View>
            </Dialog>

            {/* RESET DIALOG */}
            <Dialog
              open={showResetDialog()}
              onClose={() => showResetDialog.set(false)}
              role="alertdialog"
              accessibilityLabel="Reset Content and Settings"
            >
              <View
                style={{
                  width: 360,
                  backgroundColor: pal.menuBg,
                  borderRadius: 16,
                  padding: 18,
                  borderWidth: 1,
                  borderColor: pal.menuBorder,
                  gap: 14,
                }}
              >
                <Text
                  style={{ fontSize: 14, fontWeight: "600", color: pal.textPrimary }}
                >
                  Reset Content and Settings?
                </Text>
                <Text style={{ fontSize: 13, color: pal.textSecondary }}>
                  Erase all user data in {dev?.name ?? "this simulator"}'s sandbox?
                </Text>
                <View
                  style={{ flexDirection: "row", justifyContent: "flex-end", gap: 10 }}
                >
                  <View
                    onPress={() => showResetDialog.set(false)}
                    style={{
                      paddingHorizontal: 14,
                      paddingVertical: 7,
                      borderRadius: 8,
                      backgroundColor: pal.cardBg,
                    }}
                  >
                    <Text style={{ fontSize: 13, color: pal.textPrimary }}>Cancel</Text>
                  </View>
                  <View
                    onPress={handleResetConfirm}
                    style={{
                      paddingHorizontal: 16,
                      paddingVertical: 7,
                      borderRadius: 8,
                      backgroundColor: pal.danger,
                    }}
                  >
                    <Text style={{ fontSize: 13, fontWeight: "600", color: "#FFFFFF" }}>
                      Reset
                    </Text>
                  </View>
                </View>
              </View>
            </Dialog>

            {/* REMOVE DIALOG */}
            <Dialog
              open={showRemoveDialog()}
              onClose={() => showRemoveDialog.set(false)}
              role="alertdialog"
              accessibilityLabel="Remove Simulator"
            >
              <View
                style={{
                  width: 340,
                  backgroundColor: pal.menuBg,
                  borderRadius: 16,
                  padding: 18,
                  borderWidth: 1,
                  borderColor: pal.menuBorder,
                  gap: 14,
                }}
              >
                <Text
                  style={{ fontSize: 14, fontWeight: "600", color: pal.textPrimary }}
                >
                  Remove Simulator?
                </Text>
                <Text style={{ fontSize: 13, color: pal.textSecondary }}>
                  Remove "{dev?.name ?? ""}" from the simulator list?
                </Text>
                <View
                  style={{ flexDirection: "row", justifyContent: "flex-end", gap: 10 }}
                >
                  <View
                    onPress={() => showRemoveDialog.set(false)}
                    style={{
                      paddingHorizontal: 14,
                      paddingVertical: 7,
                      borderRadius: 8,
                      backgroundColor: pal.cardBg,
                    }}
                  >
                    <Text style={{ fontSize: 13, color: pal.textPrimary }}>Cancel</Text>
                  </View>
                  <View
                    onPress={handleRemoveConfirm}
                    style={{
                      paddingHorizontal: 16,
                      paddingVertical: 7,
                      borderRadius: 8,
                      backgroundColor: pal.danger,
                    }}
                  >
                    <Text style={{ fontSize: 13, fontWeight: "600", color: "#FFFFFF" }}>
                      Remove
                    </Text>
                  </View>
                </View>
              </View>
            </Dialog>

            {/* TOAST */}
            {toastMsg().length > 0 && (
              <View
                style={{
                  position: "absolute",
                  bottom: 68,
                  left: "50%",
                  marginLeft: -130,
                  width: 260,
                  backgroundColor: pal.isDark
                    ? "rgba(42,43,59,0.95)"
                    : "rgba(28,28,32,0.9)",
                  borderRadius: 14,
                  paddingHorizontal: 14,
                  paddingVertical: 8,
                  alignItems: "center",
                  pointerEvents: "none",
                }}
              >
                <Text style={{ fontSize: 12, color: "#FFFFFF", textAlign: "center" }}>
                  {toastMsg()}
                </Text>
              </View>
            )}
          </View>
        );
      }}
    </Window>
  );
}

mount(App);
