import QtQuick
import QtQuick.Controls as Controls
import Quickshell
import Quickshell.Io
import qs.Commons
import qs.Commons as Commons
import qs.Ui
import "Model.js" as Model

// The queue and the history in an ordinary window the compositor can tile.
// It exists only while it is open. The panel owns the state and runs the
// commands; this only shows more of it at a time.
FloatingWindow {
  id: root

  required property var panel
  signal dismissed()

  property string page: "queue" // or "history"
  property var history: []
  property var picked: [] // keys, in the order of the list
  property string anchor: ""
  property string cursor: ""
  property string armed: "" // the destructive button that was pressed once

  readonly property color ink: Commons.Color.foreground
  readonly property color dim: Util.alpha(ink, 0.7)
  readonly property color line: Util.alpha(ink, 0.14)
  readonly property real side: Style.space(20)

  readonly property var queued: Model.queueRows(panel.queue)
  readonly property var rows: Model.matching(page === "queue" ? queued : history, needle.text)
  readonly property var chosen: rows.filter(function (r) { return root.picked.indexOf(r.key) >= 0 })
  readonly property int missing: history.filter(function (e) { return e.missing }).length

  title: "Catch"
  color: Commons.Color.background
  implicitWidth: Style.space(860)
  implicitHeight: Style.space(620)
  minimumSize: Qt.size(Style.space(520), Style.space(320))
  onClosed: root.dismissed()
  onPageChanged: { picked = []; anchor = ""; cursor = "" }
  onPickedChanged: armed = ""

  // ---- The history ----------------------------------------------------------

  readonly property string savedMark: JSON.stringify(panel.queue.saved || {})
  onSavedMarkChanged: reader.again()
  // Files may have been deleted elsewhere meanwhile.
  readonly property bool inFront: surface.Window.active
  onInFrontChanged: if (inFront) reader.again()

  Process {
    id: reader
    property bool stale: false
    function again() { if (running) stale = true; else running = true }
    command: ["catch", "history", "--json"]
    running: true
    stdout: StdioCollector { id: printed }
    onExited: function (code) {
      if (code === 0) root.history = Model.parseHistory(printed.text)
      if (stale) { stale = false; running = true }
    }
  }

  // ---- Choosing -------------------------------------------------------------

  function pick(key, modifiers) {
    var how = (modifiers & Qt.ShiftModifier) ? "range" : (modifiers & Qt.ControlModifier) ? "toggle" : ""
    picked = Model.choose(rows.map(function (r) { return r.key }), picked, anchor, key, how)
    if (how !== "range") anchor = key
    cursor = key
    keys.forceActiveFocus()
  }
  function move(step, modifiers) {
    if (rows.length === 0) return
    var at = rows.findIndex(function (r) { return r.key === root.cursor })
    var to = at < 0 ? 0 : Math.max(0, Math.min(rows.length - 1, at + step))
    pick(rows[to].key, modifiers & Qt.ShiftModifier)
    list.positionViewAtIndex(to, ListView.Contain)
  }
  function chooseAll() { picked = rows.map(function (r) { return r.key }) }
  function show(name) { page = name; needle.clear(); keys.forceActiveFocus() }
  function back() {
    if (armed !== "") armed = ""
    else if (needle.text !== "") needle.clear()
    else if (picked.length > 0) picked = []
    else dismissed()
    keys.forceActiveFocus()
  }

  // ---- Doing ----------------------------------------------------------------

  // Destructive buttons ask by changing their words; the second press acts.
  function sure(name) {
    if (armed === name) { armed = ""; return true }
    armed = name
    disarm.restart()
    return false
  }
  Timer { id: disarm; interval: 5000; onTriggered: root.armed = "" }

  function moving(d) { return d.status === "queued" || d.status === "downloading" }
  function toggle(list) {
    var go = list.filter(root.moving)
    var verb = go.length > 0 ? "pause" : "resume"
    if (go.length === 0) go = list
    go.forEach(function (d) { root.panel.runRow([verb, d.id], "Could not " + verb + " that download.") })
  }
  function removeQueued(list) {
    if (list.length > 0) panel.runRow(["remove"].concat(list.map(function (d) { return d.id })), "Could not remove that download.")
  }
  // Links go over stdin: they can hold private tokens.
  function forget(list, withFiles) {
    if (list.length === 0) return
    var links = list.map(function (e) { return e.url }).join(" ")
    panel.runRow(["forget"].concat(withFiles ? ["--delete-file"] : []).concat(["-"]),
      withFiles ? "Could not delete that file." : "Could not forget that download.", links)
  }
  function open(path) { Quickshell.execDetached(["xdg-open", path]) }
  function activate(row) {
    if (!row) return
    if (page === "queue") toggle([row])
    else if (row.missing) fetchAgain(row)
    else open(row.file)
  }
  function fetchAgain(row) { panel.catchUrl(row.url); show("queue") }
  function removeChosen(withFiles) {
    if (chosen.length === 0) return
    if (withFiles && page === "history") { if (sure("files")) forget(chosen, true) }
    else if (chosen.length > 1 && !sure("many")) return
    else if (page === "queue") removeQueued(chosen)
    else forget(chosen, false)
  }
  function paste() {
    var links = Model.clipboardLinks(Quickshell.clipboardText)
    links.forEach(function (l) { root.panel.catchUrl(l) })
    if (links.length > 0) show("queue")
  }

  function whenText(at) {
    if (at <= 0) return ""
    var date = new Date(at * 1000)
    var days = Model.daysAgo(at, Date.now())
    var format = Qt.locale(Commons.I18n.formatLocale)
    if (days <= 1) return (days === 1 ? "Yesterday " : "Today ") + date.toLocaleTimeString(format, Locale.ShortFormat)
    return date.toLocaleDateString(format, date.getFullYear() === new Date().getFullYear() ? "d MMM" : "d MMM yyyy")
  }
  function aboutQueued(d) {
    if (d.status === "error") return d.error || "Failed"
    var parts = [Model.statusLabelFor(d), Model.siteOf(d.url)]
    if (d.bytes > 0 || d.total > 0) parts.push(panel.sizeText(d))
    if (d.status === "downloading") parts = parts.concat([panel.speedFor(d.id), panel.etaFor(d.id)])
    return parts.filter(function (p) { return !!p }).join("  ")
  }
  function aboutSaved(e) {
    var folder = e.path.split("/").slice(0, -1).join("/")
    return (e.missing ? ["The file is gone", Model.siteOf(e.url)] : [Model.siteOf(e.url), folder, Model.formatBytes(e.bytes)])
      .filter(function (p) { return !!p }).join("  ")
  }

  component Words: Text {
    textFormat: Text.PlainText
    color: root.ink
    font.family: Style.font.family
    font.pixelSize: Style.font.body
    elide: Text.ElideRight
  }
  // A flat button; it warns while it is armed.
  component Act: Rectangle {
    id: act
    property string text: ""
    property string icon: ""
    property string name: text
    property bool warn: false
    signal clicked()
    readonly property color tone: warn ? Commons.Color.urgent : root.ink
    implicitWidth: text === "" ? implicitHeight : label.implicitWidth + Style.space(24)
    implicitHeight: Style.space(32)
    radius: Style.cornerRadius
    color: area.containsMouse ? Util.alpha(root.ink, 0.1) : "transparent"
    border { width: text === "" ? 0 : 1; color: warn ? Commons.Color.urgent : root.line }
    Accessible.role: Accessible.Button
    Accessible.name: name
    Accessible.onPressAction: act.clicked()
    Words { id: label; anchors.centerIn: parent; text: act.text || act.icon; color: act.tone; font.pixelSize: act.text === "" ? Style.font.icon : Style.font.body }
    MouseArea { id: area; anchors.fill: parent; hoverEnabled: true; cursorShape: Qt.PointingHandCursor; onClicked: act.clicked() }
  }

  Rectangle {
    id: surface
    anchors.fill: parent
    color: root.color

    Item {
      id: keys
      anchors.fill: parent
      focus: true
      Keys.onPressed: function (event) {
        event.accepted = true
        var here = root.rows.find(function (r) { return r.key === root.cursor })
        if (event.key === Qt.Key_Escape) root.back()
        else if (event.key === Qt.Key_Up) root.move(-1, event.modifiers)
        else if (event.key === Qt.Key_Down) root.move(1, event.modifiers)
        else if (event.key === Qt.Key_PageUp) root.move(-8, event.modifiers)
        else if (event.key === Qt.Key_PageDown) root.move(8, event.modifiers)
        else if (event.key === Qt.Key_Home) root.move(-root.rows.length, event.modifiers)
        else if (event.key === Qt.Key_End) root.move(root.rows.length, event.modifiers)
        else if (event.key === Qt.Key_Return || event.key === Qt.Key_Enter) root.activate(here)
        else if (event.key === Qt.Key_Space && root.page === "queue") root.toggle(root.chosen)
        else if (event.key === Qt.Key_Delete) root.removeChosen((event.modifiers & Qt.ShiftModifier) !== 0)
        else event.accepted = false
      }
    }
    // These work from the search field too, and with any keyboard layout.
    Shortcut { sequence: "Ctrl+1"; onActivated: root.show("queue") }
    Shortcut { sequence: "Ctrl+2"; onActivated: root.show("history") }
    Shortcut { sequence: "Ctrl+F"; onActivated: { needle.forceActiveFocus(); needle.selectAll() } }
    Shortcut { sequence: "Ctrl+A"; onActivated: root.chooseAll() }
    Shortcut { sequence: "Ctrl+V"; onActivated: root.paste() }
    Shortcut { sequence: "Ctrl+W"; onActivated: root.dismissed() }

    // ---- Header -------------------------------------------------------------

    Item {
      id: header
      anchors { left: parent.left; right: parent.right; top: parent.top }
      height: Style.space(56)
      Rectangle { anchors { left: parent.left; right: parent.right; bottom: parent.bottom } height: 1; color: root.line }
      Row {
        anchors { left: parent.left; leftMargin: root.side; top: parent.top; bottom: parent.bottom }
        spacing: Style.space(20)
        Repeater {
          model: ["queue", "history"]
          Item {
            id: tab
            required property string modelData
            readonly property bool on: root.page === modelData
            readonly property int count: modelData === "queue" ? root.queued.length : root.history.length
            width: tabText.implicitWidth
            height: header.height
            Accessible.role: Accessible.PageTab
            Accessible.name: tabText.text
            Words {
              id: tabText
              anchors.centerIn: parent
              text: (tab.modelData === "queue" ? "Queue" : "History") + (tab.count > 0 ? " " + Model.grouped(tab.count) : "")
              font.pixelSize: Style.font.subtitle
              font.bold: tab.on
              color: tab.on ? root.ink : root.dim
            }
            Rectangle { visible: tab.on; anchors { left: parent.left; right: parent.right; bottom: parent.bottom } height: Style.space(2); color: Commons.Color.accent }
            MouseArea { anchors.fill: parent; cursorShape: Qt.PointingHandCursor; onClicked: root.show(tab.modelData) }
          }
        }
      }
      Row {
        anchors { right: parent.right; rightMargin: root.side; verticalCenter: parent.verticalCenter }
        spacing: Style.space(8)
        TextField {
          id: needle
          width: Math.min(Style.space(240), surface.width * 0.36)
          anchors.verticalCenter: parent.verticalCenter
          placeholderText: "Search"
          onTextChanged: root.armed = ""
          Keys.onEscapePressed: root.back()
          Keys.onDownPressed: { keys.forceActiveFocus(); root.move(1, 0) }
          onAccepted: { keys.forceActiveFocus(); root.move(1, 0) }
        }
        Act { anchors.verticalCenter: parent.verticalCenter; icon: "󰉋"; name: "Open the download folder"; onClicked: root.open(root.panel.downloadDir) }
      }
    }

    // ---- The list -----------------------------------------------------------

    ListView {
      id: list
      anchors { left: parent.left; right: parent.right; top: header.bottom; bottom: footer.top }
      clip: true
      topMargin: Style.space(6)
      bottomMargin: Style.space(6)
      boundsBehavior: Flickable.StopAtBounds
      model: ScriptModel { values: root.rows; objectProp: "key" }
      Controls.ScrollBar.vertical: Controls.ScrollBar { }
      delegate: Item {
        id: row
        required property var modelData
        readonly property bool on: root.picked.indexOf(modelData.key) >= 0
        readonly property bool waiting: root.page === "queue"
        readonly property bool wet: waiting && Model.showsWater(modelData.status, false)
        width: list.width
        height: wet ? Style.space(76) : Style.space(54)

        Rectangle {
          anchors { fill: parent; leftMargin: Style.space(8); rightMargin: Style.space(8) }
          radius: Style.cornerRadius
          color: row.on ? Util.alpha(Commons.Color.accent, 0.16) : hover.hovered ? Util.alpha(root.ink, 0.05) : "transparent"
        }
        HoverHandler { id: hover }
        MouseArea {
          anchors.fill: parent
          onClicked: function (mouse) { root.pick(row.modelData.key, mouse.modifiers) }
          onDoubleClicked: root.activate(row.modelData)
        }
        Words {
          id: glyph
          x: root.side
          width: Style.space(28)
          y: Style.space(16)
          text: root.panel.kindGlyph(row.modelData)
          color: row.modelData.missing === true ? Util.alpha(root.ink, 0.4) : root.dim
          font.pixelSize: Style.font.iconLarge
        }
        Column {
          anchors { left: glyph.right; leftMargin: Style.space(8); right: tools.left; rightMargin: Style.space(12) }
          y: Style.space(9)
          spacing: Style.space(3)
          Words { width: parent.width; text: Model.displayName(row.modelData); elide: Text.ElideMiddle; color: row.modelData.missing === true ? root.dim : root.ink }
          Words {
            width: parent.width
            text: row.waiting ? root.aboutQueued(row.modelData) : root.aboutSaved(row.modelData)
            color: row.modelData.status === "error" ? Commons.Color.urgent : root.dim
            font.pixelSize: Style.font.caption
          }
        }
        Loader {
          anchors { left: glyph.right; leftMargin: Style.space(8); right: parent.right; rightMargin: root.side; bottom: parent.bottom; bottomMargin: Style.space(10) }
          height: Style.space(12)
          active: row.wet
          sourceComponent: WaterBar {
            stage: Model.waterStage(row.modelData)
            progress: root.panel.fraction(row.modelData)
            speed: root.panel.rateFor(row.modelData.id)
            color: Commons.Color.accent
            track: Util.alpha(root.dim, 0.22)
            animated: Style.duration(1000) > 0
            running: root.visible
          }
        }
        Row {
          id: tools
          anchors { right: parent.right; rightMargin: root.side }
          y: Style.space(11)
          spacing: Style.space(2)
          Words {
            visible: !row.waiting && !hover.hovered
            anchors.verticalCenter: parent.verticalCenter
            text: visible ? root.whenText(row.modelData.at) : ""
            color: root.dim
            font.pixelSize: Style.font.caption
          }
          Act {
            visible: row.waiting
            icon: root.moving(row.modelData) ? "󰏤" : row.modelData.status === "error" ? "󰑐" : "󰐊"
            name: root.moving(row.modelData) ? "Pause" : "Resume"
            onClicked: root.toggle([row.modelData])
          }
          Act { visible: row.waiting; icon: "󰅖"; name: "Remove"; onClicked: root.removeQueued([row.modelData]) }
          Act { visible: !row.waiting && hover.hovered && row.modelData.missing; icon: "󰇚"; name: "Download again"; onClicked: root.fetchAgain(row.modelData) }
          Act {
            visible: !row.waiting && hover.hovered && !row.modelData.missing
            icon: "󰉋"
            name: "Open its folder"
            onClicked: root.open(row.modelData.file.replace(/\/[^\/]*$/, ""))
          }
          Act { visible: !row.waiting && hover.hovered; icon: "󰌹"; name: "Copy the link"; onClicked: Quickshell.clipboardText = row.modelData.url }
          Act { visible: !row.waiting && hover.hovered; icon: "󰅖"; name: "Remove from the history"; onClicked: root.forget([row.modelData], false) }
        }
      }
    }
    Words {
      anchors.centerIn: list
      visible: root.rows.length === 0
      text: needle.text !== "" ? "Nothing found" : root.page === "queue" ? "Nothing is downloading. Ctrl+V adds a copied link" : "Nothing saved yet"
      color: root.dim
      font.pixelSize: Style.font.subtitle
    }

    // ---- Footer -------------------------------------------------------------

    Item {
      id: footer
      anchors { left: parent.left; right: parent.right; bottom: parent.bottom }
      height: Style.space(52)
      Rectangle { width: parent.width; height: 1; color: root.line }
      Words {
        anchors { left: parent.left; leftMargin: root.side; right: deeds.left; rightMargin: Style.space(12); verticalCenter: parent.verticalCenter }
        readonly property var counted: root.chosen.length > 0 ? root.chosen : root.rows
        readonly property real bytes: counted.reduce(function (sum, r) { return sum + (r.missing ? 0 : r.total || r.bytes) }, 0)
        text: root.panel.actionError !== "" ? root.panel.actionError
          : (root.armed === "all" || root.armed === "many" && root.page === "history") ? "The files stay on the disk"
          : counted.length === 0 ? ""
          : (root.chosen.length > 0 ? Model.grouped(counted.length) + " selected" : Model.itemWord(counted.length)) + (bytes > 0 ? ", " + Model.formatBytes(bytes) : "")
        color: root.panel.actionError !== "" ? Commons.Color.urgent : root.dim
      }
      Row {
        id: deeds
        anchors { right: parent.right; rightMargin: root.side; verticalCenter: parent.verticalCenter }
        spacing: Style.space(8)
        // With a selection.
        Act {
          visible: root.page === "queue" && root.chosen.length > 0
          text: root.chosen.some(root.moving) ? "Pause" : "Resume"
          onClicked: root.toggle(root.chosen)
        }
        Act {
          visible: root.chosen.length > 0
          warn: root.armed === "many"
          text: warn ? "Really remove " + root.chosen.length + "?" : root.page === "queue" ? "Remove" : "Remove from history"
          onClicked: root.removeChosen(false)
        }
        Act {
          visible: root.page === "history" && root.chosen.some(function (e) { return !e.missing })
          warn: root.armed === "files"
          text: !warn ? "Delete files" : root.chosen.length === 1 ? "Delete this file for good?" : "Delete " + root.chosen.length + " files for good?"
          onClicked: root.removeChosen(true)
        }
        // Without one.
        Act {
          readonly property bool go: root.queued.some(root.moving)
          visible: root.page === "queue" && root.chosen.length === 0 && root.queued.length > 0
          text: go ? "Pause all" : "Resume all"
          onClicked: root.panel.runRow([go ? "pause" : "resume", "--all"], "Could not change the queue.")
        }
        Act {
          visible: root.page === "history" && root.chosen.length === 0 && root.missing > 0 && needle.text === ""
          text: "Remove " + Model.grouped(root.missing) + " missing"
          onClicked: root.panel.runRow(["forget", "--missing"], "Could not clean the history.")
        }
        Act {
          visible: root.page === "history" && root.chosen.length === 0 && root.history.length > 0 && needle.text === ""
          warn: root.armed === "all"
          text: warn ? "Really clear it?" : "Clear history"
          onClicked: if (root.sure("all")) root.panel.runRow(["forget", "--all"], "Could not clear the history.")
        }
      }
    }
  }
}
