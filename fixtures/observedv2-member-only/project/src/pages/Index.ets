@ObservedV2
class Model {
  @Trace value: number = 0;
}

@Observed
class V1Model {
  @Trace other: number = 0;
}

@Entry
@Component
struct ObservedV2MemberPage {
  build() {
    Column() {
      Text('x')
    }
  }
}
