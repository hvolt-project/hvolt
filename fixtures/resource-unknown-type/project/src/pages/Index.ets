@Entry
@Component
struct ResourceUnknownType {
  build() {
    Column() {
      Text($r('app.notatype.whatever'))
      Text($r('nosource.string.whatever'))
    }
  }
}
