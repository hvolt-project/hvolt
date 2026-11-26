function takesAnything(value) {
  return value;
}

@Entry
@Component
struct ImplicitAnyPage {
  aboutToAppear(): void {
    takesAnything(1);
  }

  build() {
    Column() {
      Text('x')
    }
  }
}
