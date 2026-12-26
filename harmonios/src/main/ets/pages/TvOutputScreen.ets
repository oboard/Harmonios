import { remoteKey, TV_BACK } from '../model/TvControls';
import { tvOutput } from '../model/TvOutput';

class OutputController extends XComponentController {
  changed: () => void = () => {};
  onSurfaceChanged(_id: string, _rect: SurfaceRect): void {
    this.changed();
  }
}

@Entry
@Component
struct TvOutputScreen {
  @LocalStorageProp('tvToken') token: number = -1;
  @State panelWidth: number = 1;
  private controller: OutputController = new OutputController();

  aboutToAppear(): void {
    this.controller.changed = () => this.present();
  }

  onBackPress(): boolean {
    tvOutput.key(this.token, TV_BACK);
    return true;
  }

  private present(): void {
    if (this.panelWidth <= 1) return;
    const rect = this.controller.getXComponentSurfaceRect();
    tvOutput.present(this.token, {
      id: this.controller.getXComponentSurfaceId(),
      width: Math.round(rect.surfaceWidth),
      height: Math.round(rect.surfaceHeight),
      density: this.getUIContext().vp2px(1)
    });
  }

  build() {
    Stack() {
      XComponent({ id: 'tv_output', type: XComponentType.SURFACE, controller: this.controller })
        .width(this.panelWidth)
        .height(this.panelWidth * 9 / 16)
        .onLoad(() => this.present())

    }
    .width('100%')
    .height('100%')
    .backgroundColor(Color.Black)
    .focusable(true)
    .defaultFocus(true)
    .onKeyEvent((event: KeyEvent): boolean => {
      const code = remoteKey(event.keyCode);
      if (!code) return false;
      if (event.type === KeyType.Down) tvOutput.key(this.token, code);
      return true;
    })
    .onAreaChange((_old: Area, area: Area) => {
      this.panelWidth = Math.min(Number(area.width), Number(area.height) * 16 / 9);
    })
  }
}
