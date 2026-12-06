@ReusableV2
@ComponentV2
struct ReusableChild {
  build() {
    Column() {
      Text('child')
    }
  }
}

@Component
struct PlainChild {
  build() {
    Column() {
      Text('plain')
    }
  }
}

@Entry
@Component
struct ReuseAttributePage {
  build() {
    Column() {
      ReusableChild().reuseId('a')
      PlainChild().reuse({ reuseId: () => 'b' })
    }
  }
}
