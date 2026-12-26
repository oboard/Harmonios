import { UIAbility, Want } from '@kit.AbilityKit';
import { window } from '@kit.ArkUI';
import { tvOutput } from '../model/TvOutput';

export default class TvOutputAbility extends UIAbility {
  private token: number = -1;

  onCreate(want: Want): void {
    this.token = Number(want.parameters?.['tvToken'] ?? -1);
  }

  onWindowStageCreate(stage: window.WindowStage): void {
    const win = stage.getMainWindowSync();
    const close = (): void => { this.context.terminateSelf().catch(() => {}); };
    if (!tvOutput.register(this.token, win.getWindowProperties().displayId ?? -1, close)) {
      close();
      return;
    }
    win.setWindowLayoutFullScreen(true).catch(() => {});
    win.setWindowSystemBarEnable([]).catch(() => {});
    win.setWindowKeepScreenOn(true).catch(() => {});
    win.on('displayIdChange', () => close());
    const state = new LocalStorage();
    state.setOrCreate('tvToken', this.token);
    stage.loadContent('pages/TvOutputScreen', state, (err) => {
      if (err && err.code) close();
    });
  }

  onDestroy(): void {
    tvOutput.ended(this.token);
  }
}
