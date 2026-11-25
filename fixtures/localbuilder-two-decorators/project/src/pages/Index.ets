@Entry
@Component
struct LocalBuilderTwo {
  @LocalBuilder @Builder
  content(): void {}

  build() {
    Column() {
      Text('x')
    }
  }
}
