@ComponentV2
struct LocalChildPassed {
  @Local local: number = 0;

  build() {
    Column() {
      Text(`${this.local}`)
    }
  }
}

@Entry
@ComponentV2
struct LocalParentPassed {
  @Local count: number = 0;

  build() {
    Column() {
      LocalChildPassed({ local: 1 })
    }
  }
}
