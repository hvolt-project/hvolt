// The literaral probe shape from the task: a @Builder method reference as the argument.
@Entry
@Component
struct Probe {
  build() {
    Column() {
      Text('x').contentModifier(this.myModifier)
    }
  }

  @Builder myModifier() {
    Column() { Text('m') }
  }
}
