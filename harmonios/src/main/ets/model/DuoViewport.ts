export interface DuoViewportRect {
  width: number;
  height: number;
  scale: number;
}

// The HOP-AL00 cannot reliably relaunch the guest display services when
// switching panels. Other models keep the native Duo hinge path.
export function fitsBootPanel(productModel: string, foldable: boolean): boolean {
  return foldable && productModel.trim() === 'HOP-AL00';
}

export function computeDuoViewport(
  availW: number,
  availH: number,
  targetW: number,
  targetH: number
): DuoViewportRect {
  const safeAvailW = Math.max(1, availW);
  const safeAvailH = Math.max(1, availH);
  if (targetW <= 0 || targetH <= 0) {
    return { width: safeAvailW, height: safeAvailH, scale: 1 };
  }
  const scale = Math.min(safeAvailW / targetW, safeAvailH / targetH);
  if (!Number.isFinite(scale) || scale <= 0) {
    return { width: safeAvailW, height: safeAvailH, scale: 1 };
  }
  return {
    width: Math.max(1, targetW * scale),
    height: Math.max(1, targetH * scale),
    scale: scale,
  };
}

// Use the guest frame orientation for both rendering and input. A resize
// of the physical screen alone must not rotate the virtual digitizer.
export function fitDuoWindow(width: number, height: number, panelWidth: number,
  panelHeight: number, landscape: boolean): DuoViewportRect {
  // Both Duo panels are @3x. WebKit supplies points, so scale is vp per
  // guest point even though the source panel dimensions are in pixels.
  const shortSide = Math.min(panelWidth, panelHeight) / 3;
  const longSide = Math.max(panelWidth, panelHeight) / 3;
  return computeDuoViewport(width, height, landscape ? longSide : shortSide,
    landscape ? shortSide : longSide);
}
