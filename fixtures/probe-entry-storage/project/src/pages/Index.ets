// Probe: LocalStorage handed to the page through the `@Entry` argument object.
//
// `pre_define.STORAGE_NODE` ("storageNode") is the identifier the reference emits for the
// `@Entry({ storage: … })` form (`process_ui_syntax.js::processObjectStorage` writes
// `let storageNode = …`).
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