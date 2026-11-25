@ObservedV2
class V2Model {
  @Trace value: number = 0;
}

@Entry
@Component
struct StateOfV2Type {
  @State model: V2Model = new V2Model();

  build() {
    Column() {
      Text(`${this.model.value}`)
    }
  }
}
