@Component
struct RequiredChild {
  @Require @Prop value: number;

  build() {
    Column() {
      Text(`${this.value}`)
    }
  }
}

@Entry
@Component
struct RequiredParent {
  build() {
    Column() {
      RequiredChild()
    }
  }
}
