@Entry
@Component
struct ProbeFreezeInactive {
  build() {
    Column() {
      Child()
    }
  }
}

@Component({ freezeWhenInactive: true })
struct Child {
  build() {
    Text('x')
  }
}
