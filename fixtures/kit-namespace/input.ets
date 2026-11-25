import * as ArkUINS from '@kit.ArkUI';

@Entry
@Component
struct KitNamespacePage {
  build() {
    Column() {
      Text(`${ArkUINS ? 1 : 0}`)
    }
  }
}
