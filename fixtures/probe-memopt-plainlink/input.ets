// Probe: at compatible 26, does a **non-reusable** child's @Link argument get the parent's
// backstore name (`this.__v`) in the params lambda, the way the reusable child does?
@Entry
@Component
struct Index {
  @State v: number = 1
  build() {
    Column() {
      Plain({ link: $v })
    }
  }
}

@Component
struct Plain {
  @Link link: number
  build() {
    Text('x')
  }
}
