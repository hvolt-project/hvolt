@Entry
@Component
struct MemberMultiDecorator {
  @State @Prop value: number = 1;

  build() {
    Column() {
      Text(`${this.value}`)
    }
  }
}
