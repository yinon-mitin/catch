import QtQuick

// Runs along the empty progress bar while a download's size is not known yet:
// a light with a long tail, and a quicker, fainter spark that overtakes it.
// Everything stays inside the bar and only ever moves left to right. When the
// size arrives the light fades and gives way to the ordinary fill.
Item {
  id: root

  property bool active: false
  property color color: "white"
  // One loop of the lights in ms. 0 holds a still frame (animations off).
  property int period: 3200
  property int settle: 180

  // 0 when gone, 1 when fully drawn.
  property real gain: active ? 1 : 0
  Behavior on gain { NumberAnimation { duration: root.settle; easing.type: Easing.OutCubic } }

  // Position in the loop. Every light makes a whole number of runs per loop,
  // so the jump from 1 back to 0 does not show.
  property real time: 0.3
  NumberAnimation on time {
    running: root.visible && root.period > 0
    from: 0
    to: 1
    duration: root.period
    loops: Animation.Infinite
  }

  visible: gain > 0

  component Light: Rectangle {
    // Runs made so far; the fraction is the way along the current one. A run
    // starts and ends with the light fully outside the bar.
    property real runs: 0
    readonly property real along: runs - Math.floor(runs)

    x: -width + along * (parent.width + width)
    height: parent.height
    radius: height / 2
    gradient: Gradient {
      orientation: Gradient.Horizontal
      GradientStop { position: 0; color: Qt.alpha(root.color, 0) }
      GradientStop { position: 0.5; color: Qt.alpha(root.color, 0.25) }
      GradientStop { position: 0.85; color: root.color }
      GradientStop { position: 1; color: Qt.lighter(root.color, 1.35) }
    }
  }

  // A pixel in from each end, so a light leaving the bar follows its round
  // corners closely enough.
  Item {
    x: 1
    width: root.width - 2
    height: root.height
    clip: true
    opacity: root.gain

    Light { width: parent.width * 0.16; runs: 3 * root.time + 0.4; opacity: 0.55 }
    Light { width: parent.width * 0.5; runs: 2 * root.time }
  }
}
