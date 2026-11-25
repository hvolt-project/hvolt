@ComponentV2
@Component
struct BadBoth {
  build() {
    Column() {
      Text('x')
    }
  }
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
