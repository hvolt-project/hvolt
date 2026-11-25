@Entry
@Component
struct BuilderDollarRef {
  @Builder
  content() {
    let local: number = 1;
    Text(`${local}`)
  }

  build() {
    Column() {
      this.content()
    }
  }
}
