@Entry
@Component
struct StaticLocalBuilder {
  @LocalBuilder
  static helper(): void {}

  build() {
    Column() {
      Text('static local builder')
    }
  }
}
