// Probe: XComponent container form spelled with SINGLE quotes.
//
// `process_component_build.js::isXComponentContainer` accepts the `type` initializer
// `'component'` (`XCOMPONENT_SINGLE_QUOTATION`) as the container form, which is what allows the
// XComponent to carry child components.
@Entry
@Component
struct Index {
  build() {
    Column() {
      XComponent({ id: 'xc', type: 'component' }) {
        Text('child')
      }
    }
  }
}
