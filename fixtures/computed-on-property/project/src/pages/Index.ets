@ObservedV2
class Model {
  @Computed
  value: number = 1;
}

@Entry
@Component
struct ComputedOnProperty {
  build() {
    Column() {
      Text('x')
    }
  }
}
