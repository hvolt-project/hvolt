@Component
struct ChildCard {
  build() {
    Column() {
      Text('c')
    }
  }
}

@Entry
@Component
struct ControlProbe {
  build() {
    Column() {
      Text('a').id('dup')
      Text('b').id('dup')
      ChildCard()
    }
  }
}
