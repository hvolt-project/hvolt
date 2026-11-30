import { sharedValue } from '../share/util';

@Entry
@Component
struct SharePathProbe {
  build() {
    Column() {
      Text(`${sharedValue}`)
    }
  }
}
