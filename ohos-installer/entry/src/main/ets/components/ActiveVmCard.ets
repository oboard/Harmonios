import { VmOsType, isTvGuest } from '../model/VmInstances';

@Component
export struct ActiveVmCard {
  @Prop vmName: string = '';
  @Prop osType: VmOsType = 'ios';
  @Prop subtitle: string = '';
  @Prop needsInstall: boolean = false;
  onOpenManager: () => void = () => {};
  onLaunch: () => void = () => {};

  build() {
    Row({ space: 12 }) {
      Row({ space: 12 }) {
        Column() {
          SymbolGlyph(
            isTvGuest(this.osType) ? $r('sys.symbol.aspect_ratio') : this.osType === 'watch'
              ? $r('sys.symbol.watch_fill')
              : (this.osType === 'ipados' ? $r('sys.symbol.pad') : $r('sys.symbol.phone_1'))
          )
            .fontSize(20)
            .fontColor(['#FFFFFF'])
        }
        .width(42)
        .height(42)
        .borderRadius(12)
        .backgroundColor(
          this.osType === 'watch'
            ? '#0F766E'
            : $r('sys.color.ohos_id_color_emphasize')
        )
        .justifyContent(FlexAlign.Center)

        Column({ space: 2 }) {
          Text(this.vmName)
            .fontSize(15.5)
            .fontWeight(FontWeight.Bold)
            .fontColor($r('app.color.text_primary'))
            .maxLines(1)
            .textOverflow({ overflow: TextOverflow.Ellipsis })
          Text(this.subtitle)
            .fontSize(12)
            .fontColor($r('app.color.text_secondary'))
            .maxLines(1)
            .textOverflow({ overflow: TextOverflow.Ellipsis })
        }
        .alignItems(HorizontalAlign.Start)
        .layoutWeight(1)

        SymbolGlyph($r('sys.symbol.chevron_right'))
          .fontSize(15)
          .fontColor([$r('app.color.text_secondary')])
      }
      .layoutWeight(1)
      .alignItems(VerticalAlign.Center)
      .onClick(() => this.onOpenManager())

      Button(this.needsInstall ? '安装镜像' : '启动')
        .height(34)
        .fontSize(13)
        .fontWeight(FontWeight.Medium)
        .fontColor('#FFFFFF')
        .backgroundColor(
          this.needsInstall
            ? '#D97706'
            : $r('sys.color.ohos_id_color_emphasize')
        )
        .borderRadius(11)
        .padding({ left: 16, right: 16 })
        .onClick(() => this.onLaunch())
    }
    .width('100%')
    .padding({ left: 14, right: 12, top: 12, bottom: 12 })
    .backgroundColor($r('app.color.card_background'))
    .borderRadius(18)
    .alignItems(VerticalAlign.Center)
  }
}
