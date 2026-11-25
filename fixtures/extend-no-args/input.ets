@Extend()
function fancy(): void {}

@Entry
@Component
struct ExtendNoArgs {
  build() {
    Column() {
      Text('x')
    }
  }
}
