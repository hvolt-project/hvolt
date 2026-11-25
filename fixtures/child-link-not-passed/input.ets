@Component
struct LinkChildMissing {
  @Link value: number;

  build() {
    Column() {
      Text(`${this.value}`)
    }
  }
}

@Entry
@Component
struct LinkParentMissing {
  @State count: number = 0;

  build() {
    Column() {
      LinkChildMissing()
    }
  }
}
