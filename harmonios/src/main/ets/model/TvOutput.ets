import { common } from '@kit.AbilityKit';
import { display } from '@kit.ArkUI';
import { OutputDisplay, selectOutput } from './TvControls';

export interface TvSurface {
  id: string;
  width: number;
  height: number;
  density: number;
}

// Both abilities run in the same UI process. Reject late surface callbacks
// after disconnect, backgrounding or switching back to the local panel.
class TvOutput {
  private generation: number = 0;
  private probing: number = 0;
  private target: number = -1;
  private pending: number = -1;
  private runtimeReady: boolean = false;
  private manualLocal: boolean = false;
  private enabled: boolean = false;
  private ctx?: common.UIAbilityContext;
  private keyHandler?: (key: number) => void;
  private close?: () => void;
  private attach?: (surface: TvSurface) => boolean;
  private update?: (available: boolean, external: boolean, error: string) => void;
  private restore?: () => void;
  private readonly changed = (id: number): void => { this.scan(); };
  private readonly removed = (id: number): void => {
    if (id === this.target) this.stop();
    this.scan();
  };
  refresh: number = 60;

  key(token: number, code: number): void {
    if (token === this.generation && this.enabled) this.keyHandler?.(code);
  }

  start(ctx: common.UIAbilityContext, keyHandler: (key: number) => void,
    attach: (surface: TvSurface) => boolean, restore: () => void,
    update: (available: boolean, external: boolean, error: string) => void): void {
    this.ctx = ctx;
    this.keyHandler = keyHandler;
    this.runtimeReady = false;
    this.refresh = 60;
    this.attach = attach;
    this.restore = restore;
    this.update = update;
    this.manualLocal = false;
    this.enabled = true;
    display.on('add', this.changed);
    display.on('remove', this.removed);
    display.on('change', this.changed);
    this.scan();
  }

  // Probe the display rate early, but only move video after the local
  // surface has loaded the runtime and can serve as the fallback.
  allowPresentation(): void {
    if (this.runtimeReady) return;
    this.runtimeReady = true;
    this.scan();
  }

  dispose(): void {
    this.setActive(false);
    display.off('add', this.changed);
    display.off('remove', this.removed);
    display.off('change', this.changed);
    this.ctx = undefined;
    this.keyHandler = undefined;
    this.attach = undefined;
    this.restore = undefined;
    this.update = undefined;
  }

  setActive(active: boolean): void {
    this.enabled = active;
    if (active) this.scan();
    else this.stop();
  }

  toggle(): void {
    this.manualLocal = this.target >= 0;
    if (this.manualLocal) this.stop();
    this.scan();
  }

  private stop(error: string = ''): void {
    ++this.probing;
    ++this.generation;
    clearTimeout(this.pending);
    this.pending = -1;
    const hadOutput = this.target >= 0;
    this.target = -1;
    if (hadOutput) this.restore?.();
    this.close?.();
    this.close = undefined;
    this.update?.(hadOutput, false, error);
  }

  private fail(token: number): void {
    if (this.generation !== token) return;
    this.manualLocal = true;
    this.stop('无法启用独立显示，请重试或使用系统镜像');
  }

  private async scan(): Promise<void> {
    if (!this.ctx || !this.enabled) return;
    const seq = ++this.probing;
    try {
      const displays = await display.getAllDisplays();
      if (seq !== this.probing || !this.enabled) return;
      const choices = displays.map((d: display.Display): OutputDisplay => ({
        id: d.id, alive: d.alive, refreshRate: d.refreshRate, sourceMode: d.sourceMode
      }));
      const output = selectOutput(choices, display.getDefaultDisplaySync().id, this.target);
      if (!output) {
        if (this.target >= 0) this.stop();
        this.manualLocal = false;
        this.update?.(false, false, '');
        return;
      }
      if (output.id === this.target) return;
      if (this.target >= 0) this.stop();
      this.refresh = Math.round(Math.min(240, Math.max(24, output.refreshRate || 60)));
      if (!this.runtimeReady) return;
      this.update?.(true, false, '');
      if (this.manualLocal) return;
      this.target = output.id;
      const token = ++this.generation;
      this.pending = setTimeout(() => this.fail(token), 5000);
      await this.ctx.startAbility({
        bundleName: this.ctx.abilityInfo.bundleName,
        abilityName: 'TvOutputAbility',
        parameters: { tvToken: token }
      }, { displayId: output.id });
    } catch (_) {
      if (seq === this.probing && this.target >= 0) this.fail(this.generation);
    }
  }

  register(token: number, displayId: number, close: () => void): boolean {
    if (token !== this.generation || this.target !== displayId || !this.enabled) {
      if (token === this.generation) this.fail(token);
      return false;
    }
    this.close = close;
    return true;
  }

  present(token: number, surface: TvSurface): void {
    if (token !== this.generation || !this.enabled || !this.close) return;
    if (surface.width <= 0 || surface.height <= 0 || !surface.id) return;
    let attached = false;
    try {
      attached = this.attach?.(surface) ?? false;
    } catch (_) {}
    if (!attached) {
      this.fail(token);
      return;
    }
    clearTimeout(this.pending);
    this.pending = -1;
    this.update?.(true, true, '');
  }

  ended(token: number): void {
    if (token !== this.generation) return;
    this.close = undefined;
    this.manualLocal = true;
    this.stop();
  }
}

export const tvOutput = new TvOutput();
