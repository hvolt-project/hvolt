@ComponentV2
struct V2RequiredChild {
  @Require @Param value: number = 0;

  build() {
    Column() {
      Text(`${this.value}`)
    }
  }
}

@Entry
@ComponentV2
struct V2RequiredParent {
  build() {
    Column() {
      V2RequiredChild()
    }
  }
}
