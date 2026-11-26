interface MergedShape {
  first: number;
}

interface MergedShape {
  second: string;
}

@Entry
@Component
struct DeclMergingPage {
  build() {
    Column() {
      Text('x')
    }
  }
}
