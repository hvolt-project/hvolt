@Entry({ useSharedStorage: true })
@Component
struct SharedStorageProbe {
  @StorageLink('k') v: number = 0;

  build() {
    Column() {
      Text(`${this.v}`)
    }
  }
}
