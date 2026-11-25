@Observed
class ObservedWithParam {
  @Param value: number = 0;
}

@Entry
@Component
struct ObservedWithParamPage {
  build() {
    Column() {
      Text('x')
    }
  }
}
