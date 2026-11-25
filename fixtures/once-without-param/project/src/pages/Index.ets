@ComponentV2
struct OnceWithoutParam {
  @Once once: number = 0;

  build() {
    Column() {
      Text(`${this.once}`)
    }
  }
}

@Entry
@Component
struct KitPage {
  build() {
    Column() {
      Text('page')
    }
  }
}
