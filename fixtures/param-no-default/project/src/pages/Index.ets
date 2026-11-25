@ComponentV2
struct ParamNoDefault {
  @Param value: number;

  build() {
    Column() {
      Text(`${this.value}`)
    }
  }
}

@Entry
@Component
struct ParamPage {
  build() {
    Column() {
      Text('x')
    }
  }
}
