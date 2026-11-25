@Entry
@Component
struct BuilderWithReturn {
  @Builder
  content() {
    return;
  }

  build() {
    Column() {
      Text('x')
    }
  }
}
