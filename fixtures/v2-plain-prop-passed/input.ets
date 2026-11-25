@ComponentV2
struct PlainChildPassed {
  plain: number = 0;

  build() {
    Column() {
      Text(`${this.plain}`)
    }
  }
}

@Entry
@ComponentV2
struct PlainParentPassed {
  @Local count: number = 0;

  build() {
    Column() {
      PlainChildPassed({ plain: 1 })
    }
  }
}
