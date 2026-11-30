@Entry
@Component
struct Probe {
  @State show: boolean = true;

  build() {
    Column() {
      if (this.show) {
        Text('x')
          .transition(TransitionEffect.OPACITY)
      }
    }
  }
}
