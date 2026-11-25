@Entry
@Component
struct TrackInStruct {
  @Track value: number = 0;

  build() {
    Column() {
      Text(`${this.value}`)
    }
  }
}
