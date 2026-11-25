function plain(): void {}

@Entry
@Component
struct BuilderParamInit {
  @BuilderParam bp: () => void = plain;

  build() {
    Column() {
      this.bp()
    }
  }
}
