@Entry
@Component
struct TraceInStruct {
  @Trace value: number = 0;

  build() {
    Column() {
      Text(`${this.value}`)
    }
  }
}
