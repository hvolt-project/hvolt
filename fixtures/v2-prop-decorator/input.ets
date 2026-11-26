@ComponentV2
struct PropInV2 {
  @Prop value: number = 0;

  build() {
    Column() {
      Text(`${this.value}`)
    }
  }
}

@Entry
@ComponentV2
struct PropInV2Page {
  @Local count: number = 0;

  build() {
    Column() {
      PropInV2({ value: this.count })
    }
  }
}
