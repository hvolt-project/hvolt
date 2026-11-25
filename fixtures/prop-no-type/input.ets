@Entry
@Component
struct PropNoType {
  @State value = 0;

  build() {
    Column() {
      Text(`${this.value}`)
    }
  }
}
