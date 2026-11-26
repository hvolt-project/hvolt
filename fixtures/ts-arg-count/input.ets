function twoArgs(first: number, second: number): void {
  console.log(`${first}${second}`);
}

@Entry
@Component
struct ArgCountPage {
  aboutToAppear(): void {
    twoArgs(1);
  }

  build() {
    Column() {
      Text('x')
    }
  }
}
