import { libValue } from '../common/barrel';

@Entry
@Component
struct ExportStarProbe {
  build() {
    Column() {
      Text(`${libValue}`)
    }
  }
}
