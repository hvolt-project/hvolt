// Probe: STORAGE ("storage") + STORAGE_NODE ("storageNode") via @Entry({ storage }).
let pageStorage: LocalStorage = new LocalStorage();

@Entry({ storage: pageStorage })
@Component
struct EntryStorageProbe {
  @StorageLink('count') count: number = 0;

  build() {
    Column() {
      Text(`${this.count}`)
    }
  }
}
