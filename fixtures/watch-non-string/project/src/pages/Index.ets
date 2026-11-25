@Entry
@Component
struct WatchNonString {
  @State @Watch(1) value: number = 0;

  build() {
    Column() {
      Text(`${this.value}`)
    }
  }
}
