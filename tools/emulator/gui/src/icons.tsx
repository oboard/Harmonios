import { Icon as NshIcon } from "nsh-icon";
import {
  Accessibility,
  Activity,
  AppWindow,
  ArrowLeft,
  ArrowLeftRight,
  BookOpen,
  Camera,
  Car,
  Check,
  ChevronDown,
  ChevronRight,
  ChevronUp,
  CircleDot,
  Columns2,
  Contrast,
  Copy,
  Cpu,
  Download,
  Eye,
  FileText,
  FolderOpen,
  Gauge,
  Glasses,
  Globe,
  HardDrive,
  Headphones,
  House,
  Info,
  Keyboard,
  Layers,
  LayoutGrid,
  ListFilter,
  Maximize2,
  MemoryStick,
  Mic,
  Minimize2,
  Minus,
  Monitor,
  Moon,
  MoreHorizontal,
  Palette,
  PanelLeft,
  PanelRight,
  Pause,
  Pencil,
  PictureInPicture2,
  Pin,
  PinOff,
  Play,
  Plus,
  Power,
  RectangleHorizontal,
  RefreshCw,
  RotateCcw,
  RotateCw,
  Search,
  Settings,
  SlidersHorizontal,
  Smartphone,
  Sparkles,
  Square,
  Sun,
  SunMoon,
  Tablet,
  Terminal,
  Trash2,
  Tv,
  Type,
  Volume2,
  Watch,
  Wifi,
  X,
  ZoomIn,
  ZoomOut,
} from "nsh-icon-lucide";

export type IconName =
  | "activity"
  | "cpu"
  | "memory"
  | "mobile"
  | "tablet"
  | "watch"
  | "vision"
  | "tv"
  | "apps"
  | "terminal"
  | "sidebar"
  | "sun"
  | "moon"
  | "sun-moon"
  | "monitor"
  | "settings"
  | "search"
  | "filter"
  | "play"
  | "pause"
  | "stop"
  | "refresh"
  | "rotate-cw"
  | "rotate-ccw"
  | "check"
  | "minus"
  | "plus"
  | "close"
  | "chevron"
  | "chevron-down"
  | "chevron-up"
  | "back"
  | "home"
  | "trash"
  | "sliders"
  | "spark"
  | "layers"
  | "switch-device"
  | "wifi"
  | "camera"
  | "record"
  | "power"
  | "globe"
  | "maximize"
  | "minimize"
  | "pip"
  | "pin"
  | "pin-off"
  | "keyboard"
  | "copy"
  | "app-switcher"
  | "panel-right"
  | "more"
  | "zoom-in"
  | "zoom-out"
  | "info"
  | "file-text"
  | "folder"
  | "pencil"
  | "car"
  | "palette"
  | "type"
  | "contrast"
  | "eye"
  | "accessibility"
  | "gauge"
  | "volume"
  | "headphones"
  | "mic"
  | "columns"
  | "book"
  | "rect"
  | "download"
  | "hard-drive";

const glyphs: Record<IconName, string> = {
  activity: Activity,
  cpu: Cpu,
  memory: MemoryStick,
  mobile: Smartphone,
  tablet: Tablet,
  watch: Watch,
  vision: Glasses,
  tv: Tv,
  apps: LayoutGrid,
  terminal: Terminal,
  sidebar: PanelLeft,
  sun: Sun,
  moon: Moon,
  "sun-moon": SunMoon,
  monitor: Monitor,
  settings: Settings,
  search: Search,
  filter: ListFilter,
  play: Play,
  pause: Pause,
  stop: Square,
  refresh: RefreshCw,
  "rotate-cw": RotateCw,
  "rotate-ccw": RotateCcw,
  check: Check,
  minus: Minus,
  plus: Plus,
  close: X,
  chevron: ChevronRight,
  "chevron-down": ChevronDown,
  "chevron-up": ChevronUp,
  back: ArrowLeft,
  home: House,
  trash: Trash2,
  sliders: SlidersHorizontal,
  spark: Sparkles,
  layers: Layers,
  "switch-device": ArrowLeftRight,
  wifi: Wifi,
  camera: Camera,
  record: CircleDot,
  power: Power,
  globe: Globe,
  maximize: Maximize2,
  minimize: Minimize2,
  pip: PictureInPicture2,
  pin: Pin,
  "pin-off": PinOff,
  keyboard: Keyboard,
  copy: Copy,
  "app-switcher": AppWindow,
  "panel-right": PanelRight,
  more: MoreHorizontal,
  "zoom-in": ZoomIn,
  "zoom-out": ZoomOut,
  info: Info,
  "file-text": FileText,
  folder: FolderOpen,
  pencil: Pencil,
  car: Car,
  palette: Palette,
  type: Type,
  contrast: Contrast,
  eye: Eye,
  accessibility: Accessibility,
  gauge: Gauge,
  volume: Volume2,
  headphones: Headphones,
  mic: Mic,
  columns: Columns2,
  book: BookOpen,
  rect: RectangleHorizontal,
  download: Download,
  "hard-drive": HardDrive,
};

export function Icon(props: {
  name: IconName;
  size?: number;
  tint?: string;
  weight?: number;
}) {
  return (
    <NshIcon
      icon={glyphs[props.name]}
      size={props.size ?? 15}
      strokeWidth={props.weight}
      style={props.tint ? ({ color: props.tint } as any) : undefined}
    />
  );
}
