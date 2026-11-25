@Observed
class ObservedWithComputed {
  count: number = 0;

  @Computed
  get doubled(): number {
    return this.count * 2;
  }
}

@Entry
@Component
struct ObservedWithComputedPage {
  build() {
    Column() {
      Text('x')
    }
  }
}
