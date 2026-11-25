class Base {
  tag: string = 'base';
}

@Entry
@Component
struct StructInherit extends Base {
  build() {
    Column() {
      Text(this.tag)
    }
  }
}
