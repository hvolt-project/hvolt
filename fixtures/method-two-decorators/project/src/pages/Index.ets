@Entry
@Component
struct MethodTwoDecorators {
  @Builder @Styles
  content(): void {}

  build() {
    Column() {
      Text('x')
    }
  }
}
