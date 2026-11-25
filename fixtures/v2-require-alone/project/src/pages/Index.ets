@ComponentV2
struct V2RequireAlone {
  @Require value: number = 1;

  build() {
    Column() {
      Text('x')
    }
  }
}

@Entry
@Component
struct V2RequirePage {
  build() {
    Column() {
      Text('page')
    }
  }
}
