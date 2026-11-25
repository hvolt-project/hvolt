@Entry
@Component
struct BareWatch {
  @Watch('onChange') value: number = 0;

  onChange(): void {}

  build() {
    Column() {
      Text(`${this.value}`)
    }
  }
}
