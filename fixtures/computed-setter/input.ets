@Entry
@ComponentV2
struct ComputedSetter {
  count: number = 0;

  @Computed
  get doubled(): number {
    return this.count * 2;
  }
  set doubled(value: number) {
    this.count = value / 2;
  }

  build() {
    Column() {
      Text(`${this.doubled}`)
    }
  }
}
