@ComponentV2
struct ComputedOnField {
  @Computed value: number = 1;

  build() {
    Column() {
      Text(`${this.value}`)
    }
  }
}

@Entry
@Component
struct ComputedOnFieldPage {
  build() {
    Column() {
      Text('page')
    }
  }
}
