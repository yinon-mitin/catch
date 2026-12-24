import QtQuick

// Stands in for the progress bar while a download's size is not known yet: a
// row of cells with two waves running into each other, as if the pieces were
// being gathered. When the size arrives the cells settle flat and give way to the bar.
//
// The cells are taller than the bar they replace and overflow it evenly, so
// nothing around it moves.
Item {
  id: root

  property bool active: false
  property color color: "white"
  // One loop of the waves in ms. 0 holds a still frame (animations off).
  property int period: 1600
  property int settle: 180

  // 0 when gone, 1 when fully drawn; the track under it fades by the same amount.
  property real gain: active ? 1 : 0
  Behavior on gain { NumberAnimation { duration: root.settle; easing.type: Easing.OutCubic } }

  // Position in the loop. Both waves run a whole number of times per loop, so
  // the jump from 1 back to 0 does not show.
  property real time: 0
  NumberAnimation on time {
    running: root.visible && root.period > 0
    from: 0
    to: 1
    duration: root.period
    loops: Animation.Infinite
  }

  readonly property real gap: 2
  readonly property real rest: 3
  readonly property real crest: 13
  readonly property int cells: Math.max(12, Math.floor(width / 8))

  function level(i) {
    var u = i / (cells - 1)
    var long_ = Math.sin(2 * Math.PI * (u * 1.5 - time))
    var short_ = Math.sin(2 * Math.PI * (u * 3.5 + 2 * time))
    var sum = Math.max(0, 0.65 * long_ + 0.35 * short_)
    return Math.min(1, 1.3 * Math.pow(sum, 1.3)) * gain
  }

  visible: gain > 0

  Repeater {
    model: root.cells
    delegate: Rectangle {
      required property int index
      readonly property real lift: root.level(index)

      width: (root.width - (root.cells - 1) * root.gap) / root.cells
      height: root.rest + (root.crest - root.rest) * lift
      x: index * (width + root.gap)
      y: (root.height - height) / 2
      radius: width / 2
      color: Qt.lighter(root.color, 1 + 0.3 * lift)
      opacity: root.gain * (0.22 + 0.78 * lift)
    }
  }
}
