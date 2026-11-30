@Component
struct paddingTop {
  build() {
    Column() {
      Text('x')
    }
  }
}

@Entry
@Component
struct S {
  build() {
    Column() {
      paddingTop()
    }
  }
}