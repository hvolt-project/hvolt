@Component
struct ConsumeChildPassed {
  @Consume consumed: number;

  build() {
    Column() {
      Text(`${this.consumed}`)
    }
  }
}

@Entry
@Component
struct ConsumeParentPassed {
  @Provide consumed: number = 0;

  build() {
    Column() {
      ConsumeChildPassed({ consumed: 1 })
    }
  }
}
