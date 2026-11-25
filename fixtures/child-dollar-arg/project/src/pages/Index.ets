@Component
struct ChildDollar {
  @Prop received: number = 0;

  build() {
    Column() {
      Text(`${this.received}`)
    }
  }
}

@Entry
@Component
struct ChildDollarPage {
  build() {
    Column() {
      ChildDollar({ received: $missing })
    }
  }
}
