class Worker {
  @Concurrent
  run(): void {}
}

@Entry
@Component
struct ConcurrentMethodPage {
  build() {
    Column() {
      Text('x')
    }
  }
}
