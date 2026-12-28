import type { AnimatedValue, InputStyle, JSX, MotionSpec, TextStyle, Tokens, ViewStyle } from "nsh";
import {
  Canvas,
  cleanup,
  colorScheme,
  computed,
  createAnimatedValue,
  createMotion,
  Easing,
  effect,
  Overlay,
  platform,
  reduceMotion,
  setColorScheme,
  signal,
  Text,
  token,
  View,
} from "nsh";
import {
  Button,
  Checkbox,
  Command,
  type CommandEntry,
  type CommandGroup,
  type CommandItem,
  Dialog,
  Input,
  Menu,
  MenuItem,
  MenuSeparator,
  Popover,
  Progress,
  Scrollbar,
  type ScrollbarTheme,
  Select,
  type SelectEntry,
  type SelectItem,
  Slider,
  Switch,
  Tab,
  Tabs,
  Toast,
  ToastManager,
  ToastStack,
  type ToastEntry,
} from "nsh/base";
import finishes from "./finishes.json";
import { Icon, type IconName } from "./icons";

// ---- Appearance & Gallery Design Tokens ----

export type AppearanceMode = "system" | "light" | "dark";
export const appearance = signal<AppearanceMode>("system");

export const isDark = () => colorScheme() !== "light";

export function setAppearance(next: AppearanceMode): void {
  appearance.set(next);
  setColorScheme(next);
}

export function toggleAppearance(): void {
  setAppearance(isDark() ? "light" : "dark");
}

function themed<T extends object>(dark: T, light: T): T {
  const out = {} as T;
  for (const key of Object.keys(dark) as (keyof T)[]) {
    Object.defineProperty(out, key, {
      enumerable: true,
      get: () => (isDark() ? dark : light)[key],
    });
  }
  return out;
}

function tokens<K extends string>(names: Record<K, keyof Tokens>): Record<K, string> {
  const out = {} as Record<K, string>;
  for (const key of Object.keys(names) as K[]) {
    Object.defineProperty(out, key, {
      enumerable: true,
      get: () => String(token(names[key])),
    });
  }
  return out;
}

export const colors = tokens({
  background: "background",
  surface: "card",
  inset: "inset",
  raised: "raised",
  field: "field",
  fieldBorder: "input",
  border: "border",
  line: "line",
  text: "foreground",
  muted: "muted-foreground",
  faint: "faint",
  accent: "brand",
  accentFill: "brand-fill",
  onAccent: "on-brand",
  light: "primary",
  onLight: "primary-foreground",
  sidebar: "sidebar",
  sidebarSelected: "sidebar-accent",
  sidebarBorder: "sidebar-border",
  track: "track",
  knob: "knob",
  code: "code",
  info: "info",
  warn: "warn",
  danger: "destructive",
  up: "up",
  down: "down",
  violet: "violet",
  scrim: "scrim",
});

export const tints = tokens({
  accent: "brand-tint",
  info: "info-tint",
  warn: "warn-tint",
  danger: "destructive-tint",
  up: "up-tint",
  down: "down-tint",
});

export interface Finish {
  backgroundColor?: string;
  backgroundImage?: string;
  boxShadow: string;
  borderColor?: string;
  backdropFilter?: string;
}

export const finish = themed<
  Record<
    | "card"
    | "inset"
    | "field"
    | "raised"
    | "hover"
    | "pressed"
    | "light"
    | "accent"
    | "track"
    | "fill"
    | "knob"
    | "knobOn"
    | "pill"
    | "thumb"
    | "on"
    | "chip"
    | "glass"
    | "menu"
    | "groove",
    Finish
  >
>(finishes.dark as any, finishes.light as any);

export const radius = {
  get card() {
    return Number(token("radius-card")) || 12;
  },
  get inset() {
    return Number(token("radius")) || 10;
  },
  get control() {
    return Number(token("radius-control")) || 7;
  },
};

export function alpha(color: string, a: number): string {
  return `color-mix(in srgb, ${color} ${a * 100}%, transparent)`;
}

export const hovered = (): ViewStyle => ({
  backgroundColor: alpha(colors.text, 0.05),
});

export const focusRing = (offset = 0): ViewStyle => ({
  borderColor: String(token("ring")),
  outlineStyle: "solid",
  outlineWidth: 3,
  outlineColor: isDark() ? "rgba(160,170,190,0.14)" : "rgba(100,110,130,0.14)",
  outlineOffset: offset,
});

// ---- Gallery Scrollbar Theme (gpui-component motion) ----

export const scrollbarTheme: ScrollbarTheme = {
  mode: "hover",
  motion: {
    idle: 2000,
    enter: 300,
    exit: 500,
    entrance: "fade",
    thumbHoverEntrance: "slideAndFade",
  },
  vertical: {
    class: "absolute inset-y-0 right-0 w-4 items-end p-1",
    thumbClass:
      "w-1.5 rounded-full bg-scrollbar-thumb transition-all duration-300 hover:w-2 hover:bg-scrollbar-thumb-hover active:w-2 active:bg-scrollbar-thumb-hover motion-reduce:transition-none",
  },
  horizontal: {
    class: "absolute inset-x-0 bottom-0 h-4 items-end p-1",
    thumbClass:
      "h-1.5 rounded-full bg-scrollbar-thumb transition-all duration-300 hover:h-2 hover:bg-scrollbar-thumb-hover active:h-2 active:bg-scrollbar-thumb-hover motion-reduce:transition-none",
  },
};

let scrollbarConfigured = false;
export function initGalleryChrome(): void {
  if (scrollbarConfigured) return;
  scrollbarConfigured = true;
  try {
    Scrollbar.setTheme(scrollbarTheme);
  } catch {
    // Headless test environment may omit scrollbar styling
  }
}

// ---- Gallery Motion System (Springs, Easing, Transitions) ----

export const motion = {
  press: { stiffness: 520, damping: 34 },
  settle: { stiffness: 320, damping: 30 },
  control: { stiffness: 1218, damping: 70 },
  move: { stiffness: 504, damping: 38 },
  enter: { duration: 420, easing: Easing.out(Easing.cubic) },
} as const;

export function follow(
  target: () => number,
  spring: { stiffness: number; damping: number } = motion.control
): AnimatedValue {
  const v = createAnimatedValue(target());
  let shown = target();
  effect(() => {
    const next = target();
    if (next === shown) return;
    shown = next;
    if (reduceMotion()) v.set(next);
    else v.spring(next, spring);
  });
  return v;
}

export const pressEasing = {
  transitionDuration: 150,
  transitionTimingFunction: "ease-out",
} satisfies ViewStyle;

export function pressTransition(also?: string): ViewStyle {
  return {
    transitionProperty: also ? `${also}, transform` : "transform",
    ...pressEasing,
  };
}

export function pressSink(scale = 0.97, also?: string) {
  return {
    get activeStyle(): ViewStyle {
      return reduceMotion() ? {} : { transform: [{ scale }] };
    },
    transition: pressTransition(also),
  };
}

export type PopupSide = "top" | "bottom" | "left" | "right";

const popupOrigins: Record<PopupSide, string> = {
  bottom: "top",
  top: "bottom",
  left: "right",
  right: "left",
};

export function popIn(side: PopupSide = "bottom", distance = 4): MotionSpec {
  const away = side === "top" || side === "left" ? distance : -distance;
  const axis = side === "top" || side === "bottom" ? "translateY" : "translateX";
  return {
    duration: 150,
    easing: Easing.bezier(0.16, 1, 0.3, 1),
    keyframes: { opacity: [0, 1], scale: [0.96, 1], [axis]: [away, 0] },
  };
}

export function popInStyles(side: PopupSide = "bottom", distance = 4): {
  style: ViewStyle;
  starting?: ViewStyle;
} {
  if (reduceMotion()) return { style: {} };
  const away = side === "top" || side === "left" ? distance : -distance;
  const slide = side === "top" || side === "bottom" ? { translateY: away } : { translateX: away };
  return {
    style: {
      transformOrigin: popupOrigins[side],
      transitionProperty: "opacity, transform",
      transitionDuration: 150,
      transitionTimingFunction: "cubic-bezier(0.16, 1, 0.3, 1)",
    },
    starting: { opacity: 0, transform: [{ scale: 0.96 }, slide] },
  };
}

export function popupSurface(): ViewStyle {
  return {
    borderRadius: 10,
    borderCurve: "continuous",
    borderWidth: 1,
    padding: 4,
    ...finish.menu,
  };
}

export function PopIn(props: {
  side?: PopupSide;
  class?: string;
  style?: ViewStyle;
  children: JSX.Element;
}) {
  const m = createMotion({ enter: popIn(props.side ?? "bottom") });
  return (
    <View
      class={props.class}
      style={[
        props.style ?? null,
        { transformOrigin: popupOrigins[props.side ?? "bottom"], ...m.style },
      ]}
    >
      {props.children}
    </View>
  );
}

/** Staggered entrance fade + 14pt lift matching Gallery's `Appear`. */
export function GAppear(props: {
  index?: number;
  flex?: boolean;
  class?: string;
  children: JSX.Element;
}) {
  const t = createAnimatedValue(reduceMotion() ? 1 : 0);
  if (!reduceMotion()) {
    t.timing(1, { ...motion.enter, delay: Math.min(8, props.index ?? 0) * 40 });
  }
  return (
    <View
      class={props.class}
      style={{
        flex: props.flex ? 1 : undefined,
        opacity: t,
        transform: [{ translateY: t.interpolate({ inputRange: [0, 1], outputRange: [14, 0] }) }],
      }}
    >
      {props.children}
    </View>
  );
}

// ---- Reactive Canvas Chart Palette (Light & Dark) ----

export interface ChartPalette {
  bg: string;
  surface: string;
  grid: string;
  axisLine: string;
  track: string;
  border: string;
  text: string;
  textStrong: string;
  muted: string;
  primary: string;
  brand: string;
  brandFill: string;
  info: string;
  infoFill: string;
  violet: string;
  warn: string;
  warnFill: string;
  up: string;
  down: string;
  system: string;
  budgetLine: string;
  budgetText: string;
  hoverBg: string;
}

export function chartPalette(): ChartPalette {
  if (isDark()) {
    return {
      bg: "#1a1d23",
      surface: "#1f2228",
      grid: "#2d3036",
      axisLine: "#3b3f47",
      track: "#262930",
      border: "#31343a",
      text: "#9a9ea5",
      textStrong: "#eeeff1",
      muted: "#9a9ea5",
      primary: "#c8f26d",
      brand: "#c8f26d",
      brandFill: "rgba(200, 242, 109, 0.14)",
      info: "#7ea8ff",
      infoFill: "rgba(126, 168, 255, 0.14)",
      violet: "#b9a2ff",
      warn: "#ffb547",
      warnFill: "rgba(255, 181, 71, 0.14)",
      up: "#45d49a",
      down: "#ff6170",
      system: "#6b6f76",
      budgetLine: "rgba(255, 97, 112, 0.55)",
      budgetText: "#ff6170",
      hoverBg: "rgba(22, 25, 31, 0.9)",
    };
  }
  return {
    bg: "#f1f2f5",
    surface: "#ffffff",
    grid: "#e4e4e7",
    axisLine: "#cacbcd",
    track: "#e8eaec",
    border: "#cacbcd",
    text: "#5f636a",
    textStrong: "#101319",
    muted: "#5f636a",
    primary: "#6ea614",
    brand: "#6ea614",
    brandFill: "rgba(110, 166, 20, 0.14)",
    info: "#3d63d1",
    infoFill: "rgba(61, 99, 209, 0.12)",
    violet: "#6e56c4",
    warn: "#b26a00",
    warnFill: "rgba(178, 106, 0, 0.12)",
    up: "#138a5a",
    down: "#d43a4a",
    system: "#9a9da3",
    budgetLine: "rgba(212, 58, 74, 0.55)",
    budgetText: "#d43a4a",
    hoverBg: "rgba(255, 255, 255, 0.94)",
  };
}

// ---- Resizable Handle Look (animated growing pill thumb) ----

export const handleThumbClass =
  "h-11 w-[3px] rounded-full bg-muted-foreground opacity-0 scale-y-0 transition duration-150 ease-out group-hover:opacity-40 group-hover:scale-y-[0.45] group-active:opacity-90 group-active:scale-y-100 motion-reduce:transition-none";

export function resizableHandleLook(axis: "horizontal" | "vertical" = "horizontal") {
  return {
    handleClass: axis === "horizontal" ? "h-full w-px bg-border" : "h-px w-full bg-border",
    handleThumbClass,
  };
}

// ---- Kbd & Tooltip Bubble ----

export function Kbd(props: { label: string; style?: ViewStyle }) {
  return (
    <View
      class="rounded border border-border bg-raised px-1.5"
      style={[{ height: 18, justifyContent: "center" }, props.style ?? null]}
    >
      <Text
        style={{
          fontSize: 10,
          fontWeight: "500",
          color: colors.muted,
          fontVariant: ["tabular-nums"],
          numberOfLines: 1,
        }}
      >
        {props.label}
      </Text>
    </View>
  );
}

export function GTip(props: { label: string; shortcut?: string }) {
  return (
    <View class="flex-row items-center gap-2 rounded-md border border-border bg-popover px-2 py-1">
      <Text class="text-xs text-popover-foreground">{props.label}</Text>
      <If when={props.shortcut}>
        <Kbd label={props.shortcut!} />
      </If>
    </View>
  );
}

// ---- Gallery Button (`buttonLook` + `pressSink(0.97)`) ----

export type GButtonVariant = "primary" | "secondary" | "outline" | "ghost" | "destructive";
export type GButtonSize = "xs" | "sm" | "md";

const buttonTransition = pressTransition("background-color, border-color, box-shadow, opacity");

export function GButton(props: {
  label: string;
  onPress: () => void;
  variant?: GButtonVariant;
  size?: GButtonSize;
  icon?: IconName;
  selected?: boolean;
  disabled?: boolean;
  tooltip?: JSX.Element;
  class?: string;
  testID?: string;
}) {
  const variant = () => props.variant ?? "secondary";
  const dims = () => {
    switch (props.size ?? "sm") {
      case "xs":
        return { height: 24, px: 8, font: 11, icon: 12 };
      case "md":
        return { height: 34, px: 14, font: 13, icon: 14 };
      default:
        return { height: 28, px: 11, font: 12, icon: 13 };
    }
  };

  const ink = () => {
    const v = variant();
    if (v === "primary") return props.disabled ? colors.muted : colors.onAccent;
    if (v === "destructive") return colors.danger;
    return colors.text;
  };

  const restStyle = (): ViewStyle => {
    const v = variant();
    if (v === "primary") {
      return props.disabled ? finish.raised : { ...finish.accent, opacity: props.selected ? 0.88 : 1 };
    }
    if (v === "destructive") {
      return {
        boxShadow: finish.raised.boxShadow,
        backgroundColor: props.selected ? alpha(colors.danger, 0.2) : tints.danger,
        borderColor: alpha(colors.danger, 0.34),
      };
    }
    if (v === "ghost") {
      return {
        backgroundColor: props.selected ? String(token("accent")) : "transparent",
        borderColor: "transparent",
      };
    }
    if (v === "outline") {
      return {
        backgroundColor: props.selected ? String(token("accent")) : colors.surface,
        borderColor: colors.border,
        boxShadow: finish.card.boxShadow,
      };
    }
    return props.selected ? finish.on : finish.raised;
  };

  const hoverStyle = (): ViewStyle | undefined => {
    if (props.disabled || props.selected) return undefined;
    const v = variant();
    if (v === "primary") return { opacity: 0.94 };
    if (v === "destructive") return { backgroundColor: alpha(colors.danger, 0.16) };
    if (v === "ghost") return hovered();
    return finish.hover;
  };

  const activeStyle = (): ViewStyle | undefined => {
    if (props.disabled) return undefined;
    const v = variant();
    const shade: ViewStyle =
      v === "primary"
        ? { opacity: 0.88 }
        : v === "destructive"
          ? { backgroundColor: alpha(colors.danger, 0.22), boxShadow: "none" }
          : finish.pressed;
    return { ...shade, ...pressSink(0.97).activeStyle };
  };

  return (
    <Button
      testID={props.testID}
      disabled={props.disabled}
      onPress={props.onPress}
      tooltip={props.tooltip}
      class={props.class}
      style={{
        height: dims().height,
        paddingHorizontal: dims().px,
        borderRadius: radius.control,
        borderCurve: "continuous",
        borderWidth: 1,
        flexDirection: "row",
        alignItems: "center",
        justifyContent: "center",
        gap: 6,
        ...restStyle(),
        ...buttonTransition,
      }}
      hoverStyle={hoverStyle()}
      activeStyle={activeStyle()}
      focusVisibleStyle={focusRing()}
      disabledStyle={{ opacity: 0.5 }}
    >
      <If when={props.icon}>
        <Icon name={props.icon!} size={dims().icon} tint={ink()} />
      </If>
      <Text
        style={{
          fontSize: dims().font,
          fontWeight: variant() === "primary" ? "600" : "500",
          color: ink(),
          numberOfLines: 1,
        }}
      >
        {props.label}
      </Text>
    </Button>
  );
}

/** Compact Gallery Icon Button (28x28, 90% tactile sink, native Tooltip). */
export function GIconButton(props: {
  icon: IconName;
  label: string;
  shortcut?: string;
  on?: boolean;
  variant?: "ghost" | "secondary";
  tone?: "danger";
  disabled?: boolean;
  onPress: () => void;
  testID?: string;
}) {
  const raised = () => props.variant === "secondary";
  const tint = () =>
    props.on
      ? colors.accent
      : props.tone === "danger"
        ? colors.danger
        : raised()
          ? colors.text
          : colors.muted;
  return (
    <Button
      testID={props.testID}
      disabled={props.disabled}
      onPress={props.onPress}
      accessibilityLabel={props.label}
      tooltip={<GTip label={props.label} shortcut={props.shortcut} />}
      style={{
        width: 28,
        height: 28,
        borderRadius: radius.control,
        borderCurve: "continuous",
        borderWidth: 1,
        borderColor: "transparent",
        alignItems: "center",
        justifyContent: "center",
        backgroundColor: props.on ? tints.accent : "transparent",
        ...(raised() && !props.on ? finish.raised : {}),
        ...buttonTransition,
      }}
      hoverStyle={
        props.on || props.disabled
          ? undefined
          : props.tone === "danger"
            ? { backgroundColor: tints.danger }
            : raised()
              ? finish.hover
              : hovered()
      }
      activeStyle={
        props.disabled
          ? undefined
          : {
              ...(raised() ? finish.pressed : { backgroundColor: alpha(colors.text, 0.1) }),
              ...pressSink(0.9).activeStyle,
            }
      }
      focusVisibleStyle={focusRing()}
      disabledStyle={{ opacity: 0.5 }}
    >
      <Icon name={props.icon} size={15} tint={tint()} />
    </Button>
  );
}

// ---- Gallery Badge, Card, KPI Card, Halftone Banner ----

export type BadgeTone = "neutral" | "brand" | "info" | "warn" | "up" | "down" | "violet";

export function GBadge(props: { label: string; tone?: BadgeTone; dot?: boolean; pulse?: boolean }) {
  const toneColors = () => {
    switch (props.tone ?? "neutral") {
      case "brand":
        return { bg: tints.accent, border: alpha(colors.accent, 0.35), txt: colors.accent };
      case "up":
        return { bg: tints.up, border: alpha(colors.up, 0.32), txt: colors.up };
      case "warn":
        return { bg: tints.warn, border: alpha(colors.warn, 0.32), txt: colors.warn };
      case "down":
        return { bg: tints.danger, border: alpha(colors.danger, 0.32), txt: colors.danger };
      case "info":
        return { bg: tints.info, border: alpha(colors.info, 0.32), txt: colors.info };
      case "violet":
        return { bg: alpha(colors.violet, isDark() ? 0.16 : 0.1), border: alpha(colors.violet, 0.32), txt: colors.violet };
      default:
        return { bg: colors.inset, border: colors.border, txt: colors.muted };
    }
  };
  return (
    <View
      style={{
        flexDirection: "row",
        alignItems: "center",
        gap: 6,
        paddingHorizontal: 8,
        paddingVertical: 2,
        borderRadius: 999,
        borderWidth: 1,
        backgroundColor: toneColors().bg,
        borderColor: toneColors().border,
        transitionProperty: "background-color, border-color",
        transitionDuration: 150,
      }}
    >
      <If when={props.dot}>
        <View
          class={props.pulse ? "animate-pulse" : undefined}
          style={{
            width: 6,
            height: 6,
            borderRadius: 3,
            backgroundColor: toneColors().txt,
          }}
        />
      </If>
      <Text
        style={{
          fontSize: 11,
          fontWeight: "500",
          color: toneColors().txt,
          fontVariant: ["tabular-nums"],
        }}
      >
        {props.label}
      </Text>
    </View>
  );
}

export function GCard(props: {
  title?: string;
  subtitle?: string;
  icon?: IconName;
  right?: JSX.Element;
  class?: string;
  children?: JSX.Element;
}) {
  return (
    <View
      class={`p-3.5 gap-2.5 ${props.class ?? ""}`}
      style={{
        backgroundColor: colors.surface,
        borderWidth: 1,
        borderColor: colors.border,
        borderRadius: radius.card,
        borderCurve: "continuous",
        ...finish.card,
      }}
    >
      <If when={props.title || props.right}>
        <View class="flex-row flex-wrap items-center justify-between gap-2">
          <View class="flex-row items-center gap-2">
            <If when={props.icon}>
              <View
                style={{
                  width: 24,
                  height: 24,
                  borderRadius: 6,
                  borderCurve: "continuous",
                  borderWidth: 1,
                  borderColor: colors.border,
                  backgroundColor: colors.raised,
                  ...finish.raised,
                  alignItems: "center",
                  justifyContent: "center",
                }}
              >
                <Icon name={props.icon!} size={13} tint={colors.muted} />
              </View>
            </If>
            <View class="gap-0.5">
              <If when={props.title}>
                <Text class="text-sm font-semibold text-card-foreground">{props.title}</Text>
              </If>
              <If when={props.subtitle}>
                <Text class="text-[11px] text-muted-foreground">{props.subtitle}</Text>
              </If>
            </View>
          </View>
          {props.right}
        </View>
      </If>
      {props.children}
    </View>
  );
}

export function GKpiCard(props: {
  label: string;
  value: string;
  hint?: string;
  tone?: BadgeTone;
}) {
  const valColor = () => {
    switch (props.tone) {
      case "brand":
        return colors.accent;
      case "up":
        return colors.up;
      case "warn":
        return colors.warn;
      case "down":
        return colors.danger;
      case "info":
        return colors.info;
      case "violet":
        return colors.violet;
      default:
        return colors.text;
    }
  };
  return (
    <View
      class="flex-1 p-3.5 gap-1"
      style={{
        backgroundColor: colors.surface,
        borderWidth: 1,
        borderColor: colors.border,
        borderRadius: radius.card,
        borderCurve: "continuous",
        ...finish.card,
      }}
    >
      <Text class="text-[11px] font-medium text-muted-foreground">{props.label}</Text>
      <Text
        style={{
          fontSize: 24,
          fontWeight: "700",
          color: valColor(),
          fontVariant: ["tabular-nums"],
          transitionProperty: "color",
          transitionDuration: 160,
        }}
      >
        {props.value}
      </Text>
      <If when={props.hint}>
        <Text class="text-[11px] text-muted-foreground">{props.hint}</Text>
      </If>
    </View>
  );
}

export function GHalftoneBanner(props: {
  title: string;
  subtitle: string;
  description: string;
  right?: JSX.Element;
}) {
  return (
    <View
      style={{
        paddingHorizontal: 20,
        paddingVertical: 18,
        gap: 10,
        borderRadius: 14,
        borderCurve: "continuous",
        borderWidth: 1,
        borderColor: colors.border,
        backgroundColor: colors.surface,
        overflow: "hidden",
        ...finish.card,
      }}
    >
      <Canvas
        style={{ position: "absolute", top: 0, right: 0, bottom: 0, left: 0, pointerEvents: "none" }}
        draw={(cx, { width, height }) => {
          const cell = 12;
          const dot = alpha(colors.text, isDark() ? 0.25 : 0.18);
          const lit = colors.accent;
          for (let y = cell / 2; y < height; y += cell) {
            for (let x = cell / 2; x < width; x += cell) {
              const d = Math.hypot((width - x) / (width * 0.72), y / (height * 1.35));
              const k = 1 - d;
              if (k <= 0) continue;
              const n = Math.sin(x * 12.9898 + y * 78.233) * 43758.5453;
              const f = n - Math.floor(n);
              const r = (0.5 + 1.8 * k) * (0.55 + 0.45 * f);
              cx.fillStyle = f > 0.94 && k > 0.45 ? lit : dot;
              cx.beginPath();
              cx.arc(x, y, r, 0, Math.PI * 2);
              cx.fill();
            }
          }
        }}
      />
      <View class="flex-row flex-wrap items-center justify-between gap-3">
        <View class="flex-row items-center gap-3">
          <GLogo size={38} />
          <View class="gap-0.5">
            <Text style={{ fontSize: 20, fontWeight: "700", letterSpacing: -0.4, color: colors.text }}>
              {props.title}
            </Text>
            <Text style={{ fontSize: 13, fontWeight: "500", color: colors.accent }}>
              {props.subtitle}
            </Text>
          </View>
        </View>
        {props.right}
      </View>
      <Text class="text-xs text-muted-foreground">{props.description}</Text>
    </View>
  );
}

// ---- Gallery Spring Switch (`switchLook`) ----

export function GSwitch(props: {
  checked: boolean;
  label?: string;
  onChange: (checked: boolean) => void;
}) {
  const t = follow(() => (props.checked ? 1 : 0), motion.move);
  // Desktop geometry: 28 x 16, border 1, inset 1, knob 12 -> travel = 12
  const x = t.interpolate({ inputRange: [0, 1], outputRange: [0, 12] });
  return (
    <View class="flex-row items-center gap-2">
      <Switch
        checked={props.checked}
        onChange={(e) => props.onChange(e.checked)}
        accessibilityLabel={props.label ?? "Toggle"}
        trackClass="rtl:-scale-x-100"
        trackStyle={{
          width: 28,
          height: 16,
          borderRadius: 8,
          padding: 1,
          backgroundColor: t.interpolate({
            inputRange: [0, 1],
            outputRange: [colors.track, colors.accentFill],
          }),
          borderWidth: 1,
          borderColor: props.checked ? finish.fill.borderColor : finish.track.borderColor,
          boxShadow: props.checked ? finish.fill.boxShadow : finish.track.boxShadow,
          transitionProperty: "border-color, box-shadow",
          transitionDuration: 150,
        }}
        thumbStyle={{
          position: "absolute",
          left: 1,
          top: 1,
          width: 12,
          height: 12,
          borderRadius: 6,
          borderWidth: 1,
          ...(props.checked ? finish.knobOn : finish.knob),
          transform: [{ translateX: x }],
        }}
      />
      <If when={props.label}>
        <Text class="text-xs text-foreground">{props.label}</Text>
      </If>
    </View>
  );
}

// ---- Gallery Spring Checkbox (`checkboxLook` + `CheckboxMark`) ----

function CheckboxMark(props: { checked: boolean }) {
  const on = follow(() => (props.checked ? 1 : 0), motion.control);
  return (
    <View style={{ width: 14, height: 14 }}>
      <View
        style={{
          pointerEvents: "none",
          position: "absolute",
          top: -1,
          left: -1,
          right: -1,
          bottom: -1,
          borderRadius: 5,
          borderWidth: 1,
          ...finish.light,
          opacity: on,
        }}
      />
      <View
        style={{
          position: "absolute",
          top: 0,
          left: 0,
          right: 0,
          bottom: 0,
          alignItems: "center",
          justifyContent: "center",
          pointerEvents: "none",
          opacity: on,
          transform: [{ scale: on.interpolate({ inputRange: [0, 1], outputRange: [0.75, 1] }) }],
        }}
      >
        <Icon name="check" size={11} tint={colors.onAccent} weight={3.2} />
      </View>
    </View>
  );
}

export function GCheckbox(props: {
  checked: boolean;
  label: string;
  dotColor?: string;
  onChange: (checked: boolean) => void;
}) {
  return (
    <Checkbox
      checked={props.checked}
      onChange={(e) => props.onChange(e.checked)}
      class="group flex-row items-center gap-1.5 px-2.5 py-1 rounded-lg border border-border bg-card transition-colors duration-150 hover:bg-hover active:opacity-80"
      indicatorClass="transition-transform duration-150 ease-out group-active:scale-90 motion-reduce:transition-none"
      indicatorStyle={{
        width: 16,
        height: 16,
        borderRadius: 5,
        borderWidth: 1,
        alignItems: "center",
        justifyContent: "center",
        backgroundColor: isDark() ? alpha(colors.fieldBorder, 0.3) : colors.field,
        borderColor: isDark() ? alpha(colors.text, 0.2) : colors.fieldBorder,
        boxShadow: finish.field.boxShadow,
      }}
      indicator={<CheckboxMark checked={props.checked} />}
    >
      <If when={props.dotColor}>
        <View style={{ backgroundColor: props.dotColor }} class="w-2 h-2 rounded-full" />
      </If>
      <Text class="text-[11px] font-medium text-foreground">{props.label}</Text>
    </Checkbox>
  );
}

// ---- Gallery Animated Progress (`progressLook` + `progressSweep`) ----

export function GProgress(props: {
  value: number;
  indeterminate?: boolean;
  tone?: "primary" | "info" | "warn" | "up" | "down";
  height?: number;
  label?: string;
}) {
  const height = props.height ?? 6;
  const sweep = createAnimatedValue(0);
  const travel = createAnimatedValue(120);

  effect(() => {
    if (!props.indeterminate) {
      sweep.stop();
      return;
    }
    if (reduceMotion()) {
      sweep.set(0.5);
    } else {
      sweep.keyframes([0, 1], {
        duration: 800,
        easing: Easing.bezier(0.42, 0, 0.58, 1),
        iterations: "infinite",
        direction: "alternate",
      });
    }
  });
  cleanup(() => void sweep.stop());

  const fillStyle = (): ViewStyle => {
    switch (props.tone) {
      case "info":
        return { height, borderRadius: height / 2, backgroundColor: colors.info };
      case "warn":
        return { height, borderRadius: height / 2, backgroundColor: colors.warn };
      case "up":
        return { height, borderRadius: height / 2, backgroundColor: colors.up };
      case "down":
        return { height, borderRadius: height / 2, backgroundColor: colors.danger };
      default:
        return { height, borderRadius: height / 2, backgroundImage: finish.fill.backgroundImage };
    }
  };

  const pct = () => Math.max(0, Math.min(100, props.value * 100));

  return (
    <Progress
      value={Math.max(0, Math.min(1, props.value))}
      indeterminate={props.indeterminate}
      accessibilityLabel={props.label ?? "Progress"}
      onLayout={({ bounds }) => travel.set((bounds.size.width * 2) / 3)}
      class="w-full"
      trackStyle={{
        height,
        width: "100%",
        borderRadius: height / 2,
        overflow: "hidden",
        backgroundColor: colors.track,
        boxShadow: `inset 0 0 0 1px ${finish.track.borderColor}, ${finish.track.boxShadow}`,
      }}
      indicatorClass={
        props.indeterminate
          ? "w-1/3"
          : "w-full transition duration-180 ease-[cubic-bezier(0.2,0,0,1)] motion-reduce:transition-none"
      }
      indicatorStyle={
        props.indeterminate
          ? { ...fillStyle(), transform: [{ translateX: sweep.mul(travel) }] }
          : { ...fillStyle(), translate: `${pct() - 100}% 0` }
      }
    />
  );
}

// ---- Gallery Spring Segmented Control (`nsh/base` `Tabs` + sliding `finish.thumb`) ----

export function GSegmented<T extends string | number>(props: {
  options: readonly { value: T; label: string; count?: number }[];
  value: () => T;
  onChange: (val: T) => void;
  size?: "small" | "regular";
  fill?: boolean;
}) {
  const small = props.size === "small";
  const height = small ? 24 : 28;
  const inset = 2;
  const corner = 6;
  return (
    <Tabs
      orientation="horizontal"
      style={{
        height,
        flexDirection: "row",
        alignSelf: props.fill ? "stretch" : "flex-start",
        padding: inset,
        borderRadius: 8,
        borderCurve: "continuous",
        backgroundColor: colors.inset,
        boxShadow: finish.track.boxShadow,
        borderWidth: 1,
        borderColor: colors.border,
      }}
      indicatorStyle={{
        top: inset,
        bottom: inset,
        borderRadius: corner,
        borderCurve: "continuous",
        borderWidth: 1,
        ...finish.thumb,
      }}
    >
      {props.options.map((opt) => {
        const selected = () => props.value() === opt.value;
        return (
          <Tab
            selected={selected()}
            onPress={() => props.onChange(opt.value)}
            style={{
              ...(props.fill ? { flex: 1, paddingHorizontal: 7 } : { paddingHorizontal: 9 }),
              borderRadius: corner,
              borderCurve: "continuous",
              borderWidth: 1,
              borderColor: "transparent",
              flexDirection: "row",
              alignItems: "center",
              justifyContent: "center",
              gap: 5,
            }}
            hoverStyle={selected() ? undefined : hovered()}
            focusVisibleStyle={focusRing()}
          >
            <Text
              style={{
                numberOfLines: 1,
                fontSize: small ? 11 : 12,
                fontWeight: "500",
                color: selected() ? colors.text : colors.muted,
              }}
            >
              {opt.label}
            </Text>
            <If when={opt.count !== undefined}>
              <Text style={{ fontSize: 10, color: colors.faint, fontVariant: ["tabular-nums"] }}>
                {String(opt.count)}
              </Text>
            </If>
          </Tab>
        );
      })}
    </Tabs>
  );
}

// ---- Gallery Capsule Tabs (NO green bottom underline; neutral raised thumb springs smoothly) ----

function GTabTitle(props: { label: string; icon?: IconName; selected: boolean }) {
  const on = follow(() => (props.selected ? 1 : 0), motion.move);
  const away = on.interpolate({ inputRange: [0, 1], outputRange: [1, 0] });
  return (
    <View style={{ flexDirection: "row", alignItems: "center", gap: 6, flexShrink: 0 }}>
      <If when={props.icon}>
        <View style={{ width: 13, height: 13 }}>
          <View style={{ position: "absolute", opacity: away }}>
            <Icon name={props.icon!} size={13} tint={colors.muted} />
          </View>
          <View style={{ position: "absolute", opacity: on }}>
            <Icon name={props.icon!} size={13} tint={colors.text} />
          </View>
        </View>
      </If>
      <Text
        style={{
          numberOfLines: 1,
          fontSize: 12,
          fontWeight: "500",
          color: on.interpolate({ inputRange: [0, 1], outputRange: [colors.muted, colors.text] }),
        }}
      >
        {props.label}
      </Text>
    </View>
  );
}

export function GTabs<T extends string>(props: {
  items: readonly { id: T; label: string; icon?: IconName }[];
  active: () => T;
  onSelect: (id: T) => void;
}) {
  const inset = 3;
  const h = 30;
  const inner = h - 2 * (inset + 1);
  return (
    <Tabs
      orientation="horizontal"
      style={{
        height: h,
        flexDirection: "row",
        alignSelf: "flex-start",
        gap: 2,
        padding: inset,
        borderRadius: h / 2,
        borderWidth: 1,
        borderColor: colors.border,
        backgroundColor: colors.inset,
        boxShadow: finish.track.boxShadow,
      }}
      indicatorStyle={{
        top: inset,
        bottom: inset,
        borderRadius: inner / 2,
        borderWidth: 1,
        ...finish.thumb,
      }}
    >
      {props.items.map((item) => {
        const selected = () => props.active() === item.id;
        return (
          <Tab
            selected={selected()}
            onPress={() => props.onSelect(item.id)}
            style={{
              paddingHorizontal: 11,
              borderRadius: inner / 2,
              borderWidth: 1,
              borderColor: "transparent",
              alignItems: "center",
              justifyContent: "center",
            }}
            hoverStyle={selected() ? undefined : hovered()}
            focusVisibleStyle={focusRing()}
          >
            <GTabTitle label={item.label} icon={item.icon} selected={selected()} />
          </Tab>
        );
      })}
    </Tabs>
  );
}

// ---- Gallery Input (`inputLook` + focus/hover edge transitions) ----

export function GInput(props: {
  value: string;
  onChange: (val: string) => void;
  onSubmit?: () => void;
  placeholder?: string;
  class?: string;
  style?: InputStyle;
  accessibilityLabel?: string;
  testID?: string;
}) {
  return (
    <Input
      testID={props.testID}
      value={props.value}
      onChange={(e) => props.onChange(e.value)}
      onSubmit={props.onSubmit}
      placeholder={props.placeholder}
      accessibilityLabel={props.accessibilityLabel ?? props.placeholder ?? "Input"}
      class={`border-input hover:border-faint focus:border-brand outline-2 -outline-offset-1 outline-brand/0 focus:outline-brand transition-colors duration-150 motion-reduce:transition-none ${props.class ?? ""}`}
      style={{
        height: 28,
        paddingHorizontal: 10,
        fontSize: 12,
        borderRadius: radius.control,
        borderCurve: "continuous",
        borderWidth: 1,
        backgroundColor: colors.field,
        color: colors.text,
        placeholderColor: colors.muted,
        caretColor: colors.accent,
        selectionColor: colors.accent,
        ...finish.field,
        ...props.style,
      }}
    />
  );
}

// ---- Gallery Select (`Select` + `popInStyles` + rotating `Chevron`) ----

export function GSelect(props: {
  items: SelectItem[];
  value: string | null;
  onChange: (value: string | null) => void;
  placeholder?: string;
  minWidth?: number;
  accessibilityLabel?: string;
}) {
  const open = signal(false);
  const currentTitle = () =>
    props.items.find((i) => i.value === props.value)?.title ?? props.placeholder ?? "Select";
  const anim = popInStyles("bottom", 4);

  return (
    <Select
      items={props.items}
      value={props.value}
      open={open()}
      onOpenChange={(e) => open.set(e.open)}
      onChange={(e) => props.onChange(e.value)}
      placeholder={props.placeholder}
      accessibilityLabel={props.accessibilityLabel ?? props.placeholder ?? "Select"}
      offset={4}
      margin={8}
      popupStyle={{
        backgroundColor: colors.raised,
        borderRadius: radius.inset,
        borderCurve: "continuous",
        borderWidth: 1,
        borderColor: colors.border,
        padding: 5,
        minWidth: props.minWidth ?? 160,
        ...finish.menu,
        ...anim.style,
      }}
      popupStartingStyle={anim.starting}
      backdropStyle={{ backgroundColor: colors.scrim }}
      itemClass="group rounded-[7px] border border-transparent transition-colors duration-100 motion-reduce:transition-none focus:border-brand/30 focus:bg-brand-tint active:opacity-70 disabled:opacity-50"
      trigger={
        <View
          style={{
            flexDirection: "row",
            alignItems: "center",
            justifyContent: "space-between",
            gap: 8,
            height: 28,
            minWidth: props.minWidth ?? 140,
            paddingHorizontal: 10,
            borderRadius: radius.control,
            borderCurve: "continuous",
            borderWidth: 1,
            borderColor: open() ? colors.faint : colors.fieldBorder,
            backgroundColor: colors.field,
            ...finish.field,
            transitionProperty: "border-color, opacity",
            transitionDuration: 120,
          }}
          hoverStyle={{ borderColor: colors.faint }}
          activeStyle={{ opacity: 0.75 }}
          focusVisibleStyle={focusRing()}
        >
          <Text
            style={{
              fontSize: 12,
              fontWeight: "500",
              color: props.value ? colors.text : colors.muted,
              numberOfLines: 1,
              flexShrink: 1,
            }}
          >
            {currentTitle()}
          </Text>
          <View
            class="transition-transform duration-150 motion-reduce:transition-none"
            style={{ transform: [{ rotate: open() ? "-90deg" : "90deg" }] }}
          >
            <Icon name="chevron" size={12} tint={colors.muted} />
          </View>
        </View>
      }
      renderItem={(entry: SelectEntry) => {
        const chosen = () => entry.value === props.value;
        return (
          <View class="flex-row items-center justify-between gap-2 px-2 py-1.5">
            <Text
              style={{
                fontSize: 12,
                fontWeight: chosen() ? "600" : "400",
                color: colors.text,
                numberOfLines: 1,
              }}
            >
              {entry.title}
            </Text>
            <If when={chosen()}>
              <Icon name="check" size={12} tint={colors.accent} weight={2.4} />
            </If>
          </View>
        );
      }}
    />
  );
}

// ---- Gallery Slider (`Slider` + `sliderLook` + floating value bubble) ----

export function GSlider(props: {
  value: number;
  min: number;
  max: number;
  step?: number;
  format?: (val: number) => string;
  label?: string;
  onChange: (val: number) => void;
}) {
  const fmt = (v: number) => (props.format ? props.format(v) : v.toFixed(1));
  return (
    <Slider
      value={props.value}
      min={props.min}
      max={props.max}
      step={props.step ?? 0.5}
      accessibilityLabel={props.label ?? "Slider"}
      onChange={(e) => {
        const v = Array.isArray(e.value) ? e.value[0] : e.value;
        props.onChange(v);
      }}
      class="flex-row items-center gap-2"
      trackClass="h-5 flex-1 justify-center px-[7px] cursor-pointer transition duration-150 motion-reduce:transition-none disabled:opacity-50"
      indicatorClass="h-1.5 rounded-full"
      indicatorStyle={{
        backgroundColor: colors.track,
        boxShadow: `inset 0 0 0 1px ${finish.track.borderColor}, ${finish.track.boxShadow}`,
      }}
      rangeClass="rounded-full"
      rangeStyle={{
        backgroundImage: finish.fill.backgroundImage,
        borderWidth: 1,
        borderColor: finish.fill.borderColor,
      }}
      thumbClass="group rounded-full transition duration-150 motion-reduce:transition-none hover:brightness-105 active:brightness-95 focus-visible:outline-3 focus-visible:outline-ring/50"
      thumbStyle={{
        width: 14,
        height: 14,
        borderWidth: 1,
        ...finish.knob,
      }}
      renderThumb={() => (
        <View
          class="absolute bottom-[20px] left-1/2 -translate-x-1/2 translate-y-0.5 opacity-0 rounded-md border border-border bg-popover px-1.5 py-0.5 shadow-sm transition duration-150 motion-reduce:transition-opacity group-hover:opacity-100 group-hover:translate-y-0 group-data-dragging:opacity-100 group-data-dragging:translate-y-0"
          style={{ pointerEvents: "none" }}
        >
          <Text class="whitespace-nowrap text-[10px] leading-4 tabular-nums text-popover-foreground">
            {fmt(props.value)}
          </Text>
        </View>
      )}
    >
      <Text class="w-[42px] text-right font-mono text-[11px] leading-none text-muted-foreground">
        {fmt(props.value)}
      </Text>
    </Slider>
  );
}

// ---- Gallery Disclosure (Accordion & Collapsible rotating chevron) ----

export function DisclosureChevron(props: { open?: boolean; accordion?: boolean }) {
  return props.accordion ? (
    <View
      class="transition-transform duration-200 motion-reduce:transition-none group-aria-expanded:rotate-180"
      style={{ width: 14, height: 14, alignItems: "center", justifyContent: "center" }}
    >
      <Icon name="chevron-down" size={14} tint={colors.muted} />
    </View>
  ) : (
    <View
      class="transition-transform duration-150 motion-reduce:transition-none"
      style={{
        width: 14,
        height: 14,
        alignItems: "center",
        justifyContent: "center",
        transform: [{ rotate: props.open ? "90deg" : "0deg" }],
      }}
    >
      <Icon name="chevron" size={14} tint={colors.muted} />
    </View>
  );
}

// ---- Gallery Menu Helper (`Menu` + `popInStyles`) ----

export function GMenu(props: {
  trigger: JSX.Element;
  placement?: "top" | "bottom" | "left" | "right";
  align?: "start" | "center" | "end";
  minWidth?: number;
  children: JSX.Element;
}) {
  const side = props.placement ?? "bottom";
  const anim = popInStyles(side, 4);
  return (
    <Menu
      placement={side}
      align={props.align ?? "end"}
      offset={6}
      trigger={props.trigger}
      popupStyle={{
        ...popupSurface(),
        minWidth: props.minWidth ?? 200,
        ...anim.style,
      }}
      popupStartingStyle={anim.starting}
      backdropStyle={{ backgroundColor: colors.scrim }}
    >
      {props.children}
    </Menu>
  );
}

export function GMenuItem(props: {
  label: string;
  icon?: IconName;
  shortcut?: string;
  checked?: boolean;
  destructive?: boolean;
  closeOnSelect?: boolean;
  onSelect: () => void;
}) {
  return (
    <MenuItem
      checked={props.checked}
      destructive={props.destructive}
      closeOnSelect={props.closeOnSelect ?? true}
      onSelect={props.onSelect}
      class="flex-row items-center gap-2 rounded-md px-2.5 h-7 transition-colors duration-100 hover:bg-accent focus:bg-accent active:opacity-70"
    >
      <If when={props.icon}>
        <Icon
          name={props.icon!}
          size={14}
          tint={props.destructive ? colors.danger : colors.muted}
        />
      </If>
      <Text
        style={{
          flex: 1,
          fontSize: 12,
          fontWeight: "500",
          color: props.destructive ? colors.danger : colors.text,
          numberOfLines: 1,
        }}
      >
        {props.label}
      </Text>
      <If when={props.shortcut}>
        <Kbd label={props.shortcut!} />
      </If>
      <If when={props.checked}>
        <Icon name="check" size={13} tint={colors.accent} weight={2.4} />
      </If>
    </MenuItem>
  );
}

export function GMenuSeparator() {
  return <MenuSeparator class="mx-1 my-1 h-px bg-border" />;
}

// ---- Gallery Popover (`Popover` + `PopIn`) ----

export function GPopover(props: {
  trigger: JSX.Element;
  placement?: PopupSide;
  align?: "start" | "center" | "end";
  width?: number;
  children: JSX.Element;
}) {
  const side = props.placement ?? "bottom";
  return (
    <Popover
      placement={side}
      align={props.align ?? "end"}
      offset={6}
      trigger={props.trigger}
    >
      <PopIn
        side={side}
        style={{
          ...popupSurface(),
          padding: 14,
          gap: 10,
          width: props.width ?? 280,
        }}
      >
        {props.children}
      </PopIn>
    </Popover>
  );
}

// ---- Gallery Command Palette (`Dialog` + `PopIn` + `Command`) ----

export interface InspectorCommand {
  id: string;
  label: string;
  group: string;
  icon?: IconName;
  shortcut?: string;
  keywords?: string[];
  onRun: () => void;
}

export function GCommandPalette(props: {
  open: () => boolean;
  onClose: () => void;
  commands: () => InspectorCommand[];
}) {
  const items = computed<CommandItem[]>(() =>
    props.commands().map((c) => ({
      id: c.id,
      label: c.label,
      group: c.group,
      shortcut: c.shortcut,
      keywords: c.keywords,
    }))
  );

  const byId = (id: string) => props.commands().find((c) => c.id === id);

  return (
    <Dialog
      open={props.open()}
      animation="fade"
      accessibilityLabel="Inspector Command Palette"
      onCancel={props.onClose}
      onOpenChange={(e) => {
        if (!e.open) props.onClose();
      }}
      backdropStyle={{ backgroundColor: colors.scrim }}
      style={{
        margin: "auto",
        width: 520,
        maxWidth: "90%",
      }}
    >
      <PopIn
        side="bottom"
        style={{
          borderRadius: 14,
          borderCurve: "continuous",
          borderWidth: 1,
          borderColor: colors.border,
          backgroundColor: colors.surface,
          overflow: "hidden",
          boxShadow: finish.menu.boxShadow,
        }}
      >
        <Command
          items={items()}
          autoFocus={true}
          placeholder="Jump to view, toggle theme, run hiperf, switch device..."
          searchBarClass="flex-row items-center gap-2 border-b border-border px-3"
          searchClass="flex-1 h-11 text-sm text-foreground placeholder:text-muted-foreground"
          listClass="p-1.5 max-h-[340px]"
          groupClass="px-2 pt-2.5 pb-1"
          separatorClass="-mx-1.5 my-1 h-px bg-border"
          itemClass="group rounded-md border border-transparent transition-colors duration-100 motion-reduce:transition-none hover:bg-hover focus:border-brand/30 focus:bg-brand-tint active:opacity-70"
          searchPrefix={<Icon name="search" size={15} tint={colors.muted} />}
          searchSuffix={<Kbd label="ESC" />}
          empty={
            <Text class="py-6 text-center text-xs text-muted-foreground">
              No matching command
            </Text>
          }
          renderGroup={(group: CommandGroup) => (
            <Text
              style={{
                fontSize: 10,
                fontWeight: "600",
                letterSpacing: 0.6,
                color: colors.faint,
              }}
            >
              {group.heading.toUpperCase()}
            </Text>
          )}
          renderItem={(entry: CommandEntry) => {
            const cmd = byId(entry.id);
            return (
              <View class="h-8 flex-row items-center gap-2.5 px-2">
                <If when={cmd?.icon}>
                  <Icon name={cmd!.icon!} size={15} tint={colors.muted} />
                </If>
                <Text class="flex-1 text-xs font-medium text-foreground" style={{ numberOfLines: 1 }}>
                  {entry.label}
                </Text>
                <If when={entry.shortcutLabel || cmd?.shortcut}>
                  <Kbd label={entry.shortcutLabel ?? cmd?.shortcut ?? ""} />
                </If>
              </View>
            );
          }}
          onSelect={(e) => {
            const cmd = byId(e.id);
            props.onClose();
            cmd?.onRun();
          }}
          onCancel={props.onClose}
        />
      </PopIn>
    </Dialog>
  );
}

// ---- Gallery Logo ----

export function GLogo(props: { size?: number }) {
  const s = props.size ?? 22;
  return (
    <View
      style={{
        width: s,
        height: s,
        borderRadius: Math.round(s * 0.28),
        borderCurve: "continuous",
        borderWidth: 1,
        alignItems: "center",
        justifyContent: "center",
        ...finish.accent,
      }}
    >
      <Text
        style={{
          fontSize: Math.max(11, Math.round(s * 0.52)),
          fontWeight: "800",
          color: colors.onAccent,
        }}
      >
        H
      </Text>
    </View>
  );
}

// ---- Gallery Animated Toast Notifications (`toast.tsx`) ----

export interface InspectorToast {
  title: string;
  description?: string;
  tone?: "info" | "success" | "error";
}

const toastManager = new ToastManager();
const toastTick = signal(0);
let toastCounter = 0;

export function pushToast(item: InspectorToast): void {
  toastCounter += 1;
  toastManager.push(`t-${toastCounter}`, item, { timeout: 3200 });
  toastTick.update((n) => n + 1);
}

export function GToaster() {
  const paused = signal(false);
  const entries = computed<ToastEntry[]>(() => {
    toastTick();
    return toastManager.visible(3);
  });

  effect(() => {
    const id = setInterval(() => {
      if (!toastManager.isEmpty()) {
        toastManager.advance(paused());
        toastTick.update((n) => n + 1);
      }
    }, 180);
    cleanup(() => clearInterval(id));
  });

  const dismiss = (id: string) => {
    toastManager.dismiss(id);
    toastTick.update((n) => n + 1);
  };

  return (
    <If when={entries().length > 0}>
      <Overlay
        style={{
          pointerEvents: "box-none",
          left: 0,
          right: 0,
          bottom: 0,
          paddingHorizontal: 16,
          paddingTop: 16,
          paddingBottom: 16,
          alignItems: "flex-end",
        }}
      >
        <ToastStack
          placement="bottomRight"
          style={{ width: 340, maxWidth: "100%" }}
          onExpandedChange={(e) => paused.set(e.expanded)}
          onCancel={() => {
            const newest = entries()
              .filter((e) => e.status !== "ending")
              .at(-1);
            if (newest) dismiss(newest.id);
          }}
        >
          <Each of={entries()} key={(e: ToastEntry) => e.id}>
            {(entry) => {
              const data = () => entry().value as InspectorToast;
              const dotColor = () =>
                data().tone === "error"
                  ? colors.danger
                  : data().tone === "success"
                    ? colors.up
                    : colors.info;
              return (
                <Toast
                  transitionStatus={entry().status}
                  onDismissRequest={() => dismiss(entry().id)}
                  class="transition-all duration-200 ease-out"
                  startingClass="opacity-0 translate-y-4"
                  endingClass="opacity-0 scale-95"
                  swipingClass="transition-none"
                  swipeDirection="right"
                  style={{
                    flexDirection: "row",
                    alignItems: "center",
                    gap: 10,
                    paddingVertical: 11,
                    paddingHorizontal: 14,
                    borderRadius: radius.inset,
                    borderCurve: "continuous",
                    borderWidth: 1,
                    borderColor: colors.border,
                    backgroundColor: colors.raised,
                    ...finish.raised,
                  }}
                >
                  <View
                    style={{
                      width: 22,
                      height: 22,
                      borderRadius: 11,
                      backgroundColor: alpha(dotColor(), 0.16),
                      alignItems: "center",
                      justifyContent: "center",
                    }}
                  >
                    <Icon
                      name={
                        data().tone === "error"
                          ? "close"
                          : data().tone === "success"
                            ? "check"
                            : "spark"
                      }
                      size={12}
                      tint={dotColor()}
                      weight={2.4}
                    />
                  </View>
                  <View style={{ flex: 1, gap: 1 }}>
                    <Text style={{ fontSize: 13, fontWeight: "600", color: colors.text }}>
                      {data().title}
                    </Text>
                    <If when={data().description}>
                      <Text
                        style={{
                          fontSize: 12,
                          color: colors.muted,
                          fontVariant: ["tabular-nums"],
                        }}
                      >
                        {data().description}
                      </Text>
                    </If>
                  </View>
                  <View
                    role="button"
                    accessibilityLabel="Close notification"
                    onPress={() => dismiss(entry().id)}
                    style={{
                      width: 24,
                      height: 24,
                      borderRadius: 12,
                      alignItems: "center",
                      justifyContent: "center",
                      ...pressTransition("background-color"),
                    }}
                    hoverStyle={hovered()}
                    activeStyle={{
                      backgroundColor: alpha(colors.text, 0.1),
                      ...pressSink(0.9).activeStyle,
                    }}
                  >
                    <Icon name="close" size={12} tint={colors.muted} />
                  </View>
                </Toast>
              );
            }}
          </Each>
        </ToastStack>
      </Overlay>
    </If>
  );
}

export const isDesktop = platform.desktop;
