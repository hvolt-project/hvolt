@Observed
class ObservedWithLocal {
  @Local value: number = 0;
}

@Entry
@Component
struct ObservedWithLocalPage {
  build() {
    Column() {
      Text('x')
    }
  }
}
