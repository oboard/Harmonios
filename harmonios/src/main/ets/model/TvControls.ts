// USB HID usage page (high word) and usage (low word).
export const TV_BACK = 0x70029;
export const TV_HOME = 0xc0060;
export const TV_PLAY = 0xc00cd;
const SELECT = 0x70028;
const RIGHT = 0x7004f;
const LEFT = 0x70050;
const DOWN = 0x70051;
const UP = 0x70052;

// HarmonyOS KeyCode values. A remote press emits a complete HID pair.
export function remoteKey(code: number): number {
  switch (code) {
    case 2012: return UP;
    case 2013: return DOWN;
    case 2014: return LEFT;
    case 2015: return RIGHT;
    case 2016:
    case 2054:
    case 2119: return SELECT;
    case 2070: return TV_BACK;
    case 2081: return TV_HOME;
    case 10:
    case 2050: return TV_PLAY;
    default: return 0;
  }
}

export class TvClickpad {
  private start: number = -1;
  private x: number = 0;
  private y: number = 0;

  begin(x: number, y: number, now: number): void {
    this.start = now;
    this.x = x;
    this.y = y;
  }

  cancel(): void {
    this.start = -1;
  }

  release(x: number, y: number, now: number): number {
    if (this.start < 0) return 0;
    const elapsed = now - this.start;
    this.cancel();
    const dx = x - this.x;
    const dy = y - this.y;
    if (Math.max(Math.abs(dx), Math.abs(dy)) <= 12) return elapsed >= 500 ? TV_HOME : SELECT;
    if (Math.abs(dx) > Math.abs(dy)) return dx > 0 ? RIGHT : LEFT;
    return dy > 0 ? DOWN : UP;
  }
}

export interface PanelFrame {
  width: number;
  height: number;
  x: number;
  y: number;
  zoom: number;
}

function bound(value: number, overflow: number): number {
  const limit = Math.max(0, overflow / 2);
  return Math.min(limit, Math.max(-limit, value));
}

export function panelFrame(w: number, h: number, ratio: number, scale: number, x: number, y: number): PanelFrame {
  const width = Math.min(w, h * ratio);
  const height = width / ratio;
  const zoom = Math.max(1, Math.min(4, scale));
  return { width, height, zoom, x: bound(x, width * zoom - w), y: bound(y, height * zoom - h) };
}

export function zoomPanel(frame: PanelFrame, w: number, h: number, factor: number,
  startX: number, startY: number, endX: number, endY: number): PanelFrame {
  const zoom = Math.max(1, Math.min(4, frame.zoom * factor));
  const delta = zoom / frame.zoom;
  return panelFrame(w, h, frame.width / frame.height, zoom,
    endX - (startX - frame.x) * delta, endY - (startY - frame.y) * delta);
}

export interface OutputDisplay {
  id: number;
  alive: boolean;
  refreshRate: number;
  sourceMode?: number;
}

// DisplaySourceMode.EXTEND / ALONE. A mirrored display already shows the
// phone window, so keep the picture there. Older systems omit sourceMode.
export function selectOutput(displays: OutputDisplay[], primary: number, current: number): OutputDisplay | undefined {
  const candidates = displays.filter((d: OutputDisplay) => d.alive && d.id !== primary &&
    (d.sourceMode === undefined || d.sourceMode === 3 || d.sourceMode === 4));
  return candidates.find((d: OutputDisplay) => d.id === current) ?? candidates[0];
}
