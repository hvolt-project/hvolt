class StyleHolder {
  @Extend(Text)
  static makeBold(): void {}
}

@Entry
@Component
struct KitPage {
  build() {
    Column() {
      Text('page')
    }
  }
}
