@Entry
@Component
struct MemberMultiBuiltin {
  @State @Local value: number = 0;

  build() {
    Column() {
      Text(`${this.value}`)
    }
  }
}
