@ComponentV2
struct V2MemberNoType {
  @Local value;

  build() {
    Column() {
      Text('x')
    }
  }
}

@Entry
@Component
struct V2Page {
  build() {
    Column() {
      Text('x')
    }
  }
}
