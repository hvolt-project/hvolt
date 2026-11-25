@ComponentV2
struct V2DecoratorOnMethod {
  @Local
  getValue(): number {
    return 1;
  }

  build() {
    Column() {
      Text('x')
    }
  }
}

@Entry
@Component
struct V2DecoratorOnMethodPage {
  build() {
    Column() {
      Text('page')
    }
  }
}
