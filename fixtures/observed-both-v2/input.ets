@Observed
@ObservedV2
class Model {
  value: number = 0;
}

@Entry
@Component
struct KitPage {
  build() {
    Column() {
      Text('page')
    }
  }
}
