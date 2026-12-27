import QtQuick
import Quickshell
import Quickshell.Io
import qs.Commons
import qs.Commons as Commons
import qs.Ui
import "Reupload.js" as Reupload

// The Reupload window: an ordinary window the compositor can tile. It reads
// the reupload queue and asks the `catch reupload` CLI to act; it never writes
// the files itself. Panel.qml loads it on right-click and unloads it on close,
// so it costs nothing while it is not in use. The worker does not need it.
FloatingWindow {
  id: root

  signal dismissed()

  property string stateDir: (Quickshell.env("XDG_STATE_HOME") || Quickshell.env("HOME") + "/.local/state") + "/omarchy/catch"
  property string section: "queue"
  property var store: Reupload.parse("")
  property var history: []
  property var openJobs: ({})
  property string cursorKey: ""
  property string armedKey: ""
  property string failure: ""
  property bool showSettings: false
  property real freeBytes: 0
  property var channels: []
  property string channelsError: ""

  // What the list says until Telegram has answered.
  readonly property var channelOptions: Reupload.channelOptions(channels, store.config, strings.t("channel.default"))
  readonly property string channelName: store.config.channel_title || store.channel

  readonly property var counts: Reupload.counts(store.jobs, history)
  readonly property bool typedLink: Reupload.isLink(input.text)
  readonly property var rows: Reupload.rows(section, store.jobs, history, openJobs, typedLink ? "" : input.text, 500)
  readonly property bool needsSetup: !store.config.tgvid
  readonly property real stagedBytes: {
    var n = 0
    store.jobs.forEach(function (j) {
      (j.items || []).forEach(function (i) {
        if (i.status !== "kept") (i.files || []).forEach(function (f) { if (!f.sent) n += f.bytes })
      })
    })
    return n
  }

  readonly property color ink: Commons.Color.foreground
  readonly property color dim: Util.alpha(ink, 0.7)
  readonly property color accent: Commons.Color.accent
  readonly property color urgent: Commons.Color.urgent

  title: strings.t("title")
  color: Commons.Color.background
  implicitWidth: Style.space(960)
  implicitHeight: Style.space(640)
  minimumSize: Qt.size(Style.space(520), Style.space(360))
  onClosed: root.dismissed()

  Commons.Translations { id: strings; directory: Qt.resolvedUrl("i18n") }

  function sizeText(bytes) {
    var s = Reupload.size(bytes)
    return Commons.I18n.formatNumber(s.value, s.decimals) + " " + s.unit
  }

  function errorText(message) {
    var key = "error:" + message
    var text = strings.t(key)
    return text === key ? message : text
  }

  function detail(row) {
    if (row.status === "confirm")
      return row.question === "repeat" ? strings.t("question.repeat")
        : strings.t(row.question === "partial" ? "question.partial" : "question.many").arg(Commons.I18n.formatNumber(row.found || 0)).arg(Commons.I18n.formatNumber((row.found || 0) - (row.known || 0)))
    if (row.error !== "") return errorText(row.error)
    var parts = [strings.t("status." + row.status)]
    if (row.kind === "job" && row.count > 0) parts.push(strings.t("progress").arg(Commons.I18n.formatNumber(row.done)).arg(Commons.I18n.formatNumber(row.count)))
    else if ((row.status === "downloading" || row.status === "sending") && row.total > 0)
      parts.push(strings.t("progress").arg(sizeText(row.bytes)).arg(sizeText(row.total)))
    else if (row.total > 0) parts.push(sizeText(row.total))
    if (row.kind === "sent") parts[0] = new Date(row.at * 1000).toLocaleString(Qt.locale(Commons.I18n.formatLocale), Locale.ShortFormat)
    if (Reupload.host(row.page) !== "") parts.push(Reupload.host(row.page))
    return parts.join("  ·  ")
  }

  function actionLabel(action, row) {
    if (action === "confirm" && row.question === "repeat") return strings.t("action.again")
    if (action === "remove" && root.armedKey === row.key) return strings.t("action.delete")
    return strings.t("action." + action)
  }

  // ---- Actions --------------------------------------------------------------

  property var pending: []

  function run(args, line) {
    pending = pending.concat([{ args: args, line: line || "" }])
    nextCommand()
  }

  function nextCommand() {
    if (runner.running || pending.length === 0) return
    var next = pending[0]
    pending = pending.slice(1)
    runner.line = next.line
    runner.command = ["catch", "reupload"].concat(next.args)
    runner.running = true
  }

  function add(keep) {
    if (!typedLink) return
    run(keep ? ["add", "--keep", "-"] : ["add", "-"], input.text.trim())
    input.clear()
    section = "queue"
    keys.forceActiveFocus()
  }

  function act(action, row) {
    // Deleting the user's files takes a second press.
    if (action === "remove" && (row.status === "kept" || row.status === "done") && armedKey !== row.key) {
      armedKey = row.key
      disarm.restart()
      return
    }
    armedKey = ""
    if (action === "open") Qt.openUrlExternally(row.link)
    else if (action === "file") Quickshell.execDetached(["xdg-open", row.path])
    else if (action === "source") Qt.openUrlExternally(row.page)
    else run(Reupload.argv(action, row))
  }

  function toggleJob(id) {
    var next = Object.assign({}, openJobs)
    next[id] = !next[id]
    openJobs = next
  }

  readonly property int cursorIndex: rows.findIndex(function (r) { return r.key === root.cursorKey })

  function moveCursor(step) {
    if (rows.length === 0) return
    var at = Math.max(0, Math.min(rows.length - 1, cursorIndex < 0 ? 0 : cursorIndex + step))
    cursorKey = rows[at].key
    list.positionViewAtIndex(at, ListView.Contain)
  }

  function activate() {
    var row = rows[cursorIndex]
    if (!row) return
    if (row.kind === "job" && row.status !== "confirm") toggleJob(row.job)
    else if (row.link !== "") act("open", row)
    else if (Reupload.actions(row).length > 0) act(Reupload.actions(row)[0], row)
  }

  function actIfPossible(names) {
    var row = rows[cursorIndex]
    if (!row) return
    var can = Reupload.actions(row)
    for (var i = 0; i < names.length; i++) if (can.indexOf(names[i]) >= 0) return act(names[i], row)
  }

  function showSection(name) {
    section = name
    cursorKey = ""
    showSettings = false
  }

  Timer { id: disarm; interval: 4000; onTriggered: root.armedKey = "" }
  Timer { id: failureTimer; interval: 8000; onTriggered: root.failure = "" }

  Process {
    id: runner
    property string line: ""
    stdinEnabled: true
    stderr: StdioCollector { id: runnerErrors }
    onStarted: if (line !== "") write(line + "\n")
    onExited: function (code) {
      if (code !== 0) {
        root.failure = runnerErrors.text.trim().split("\n")[0].replace(/^Error: /, "") || strings.t("failed")
        failureTimer.restart()
      }
      queueFile.reload()
      root.nextCommand()
    }
  }

  // Asked when the settings open: it takes a moment and needs the network.
  Process {
    id: lister
    command: ["catch", "reupload", "channels"]
    stdout: StdioCollector { id: listerOut }
    stderr: StdioCollector { id: listerErrors }
    onExited: function (code) {
      if (code === 0) root.channels = Reupload.parseChannels(listerOut.text)
      root.channelsError = code === 0 ? ""
        : listerErrors.text.trim().split("\n")[0].replace(/^Error: /, "") || strings.t("failed")
    }
  }

  function loadChannels() {
    if (needsSetup || lister.running) return
    channelsError = ""
    lister.running = true
  }

  function pickChannel(id) {
    if (id === (store.config.channel || "")) return
    run(["config", "--channel", id, "--channel-title", Reupload.channelTitle(channels, id)])
  }

  // Free space for the footer; the worker makes its own check.
  Process {
    id: space
    command: ["df", "--output=avail", "-B1", Quickshell.env("HOME")]
    running: true
    stdout: StdioCollector { onStreamFinished: root.freeBytes = Number(text.trim().split("\n").pop()) || 0 }
  }
  Timer { interval: 15000; repeat: true; running: root.visible; onTriggered: space.running = true }

  FileView {
    id: queueFile
    path: root.stateDir + "/reupload.json"
    watchChanges: true
    printErrors: false
    onFileChanged: reload()
    onLoaded: root.store = Reupload.parse(text())
  }
  FileView {
    path: root.stateDir + "/reupload-history.jsonl"
    watchChanges: true
    printErrors: false
    onFileChanged: reload()
    onLoaded: root.history = Reupload.parseHistory(text())
  }

  // ---- Layout ---------------------------------------------------------------

  component Label: Text {
    textFormat: Text.PlainText
    color: root.ink
    font.family: Style.font.family
    font.pixelSize: Style.font.body
    elide: Text.ElideRight
  }

  Rectangle {
    id: surface
    anchors.fill: parent
    color: root.color

    PanelKeyCatcher {
      id: keys
      anchors.fill: parent
      anchors.margins: Style.spacing.panelPadding
      focus: true
      blocked: input.activeFocus || pathInput.activeFocus || channelInput.popupOpen
      onMoveRequested: function (dx, dy) {
        if (dy !== 0) root.moveCursor(dy)
        else root.showSection(Reupload.SECTIONS[(Reupload.SECTIONS.indexOf(root.section) + dx + 4) % 4])
      }
      onActivateRequested: root.activate()
      onDeleteRequested: root.actIfPossible(["remove", "stop"])
      onCloseRequested: root.showSettings ? root.showSettings = false : root.dismissed()
      onTextKey: function (t, modifiers) {
        if (t === "/") input.forceActiveFocus()
        else if (t === "p") root.actIfPossible(["pause", "resume"])
        else if (t === "r") root.actIfPossible(["retry"])
        else if (t === "s") root.actIfPossible(["send"])
        else if (t === "x") root.actIfPossible(["stop", "remove"])
        else if (t >= "1" && t <= "4") root.showSection(Reupload.SECTIONS[Number(t) - 1])
      }

      Row {
        id: header
        width: parent.width
        spacing: Style.spacing.md

        TextField {
          id: input
          width: parent.width - buttons.width - parent.spacing
          placeholderText: strings.t("input")
          foreground: root.ink
          onAccepted: root.typedLink ? root.add(false) : keys.forceActiveFocus()
          Keys.onEscapePressed: { clear(); keys.forceActiveFocus() }
          Keys.onDownPressed: { keys.forceActiveFocus(); root.moveCursor(0) }
        }
        Row {
          id: buttons
          anchors.verticalCenter: input.verticalCenter
          spacing: Style.spacing.sm
          Button {
            text: strings.t("add")
            bordered: true
            selected: root.typedLink
            enabled: root.typedLink
            opacity: enabled ? 1 : 0.5
            onClicked: root.add(false)
          }
          Button {
            text: strings.t("keep")
            enabled: root.typedLink
            opacity: enabled ? 1 : 0.5
            onClicked: root.add(true)
          }
          Button {
            iconText: "󰒓"
            tooltipText: strings.t("settings")
            selected: root.showSettings
            onClicked: root.showSettings = !root.showSettings
          }
        }
      }

      Column {
        id: side
        anchors { top: header.bottom; topMargin: Style.spacing.panelGap; left: parent.left }
        width: Style.space(170)
        spacing: Style.space(2)
        Repeater {
          model: Reupload.SECTIONS
          CursorSurface {
            required property string modelData
            width: side.width
            height: Style.space(34)
            current: root.section === modelData
            foreground: root.ink
            Label {
              anchors { left: parent.left; leftMargin: Style.spacing.md; right: number.left; verticalCenter: parent.verticalCenter }
              text: strings.t("section." + parent.modelData)
            }
            Label {
              id: number
              anchors { right: parent.right; rightMargin: Style.spacing.md; verticalCenter: parent.verticalCenter }
              text: Commons.I18n.formatNumber(root.counts[parent.modelData])
              color: parent.modelData === "failed" && root.counts.failed > 0 ? root.urgent : root.dim
            }
            MouseArea { anchors.fill: parent; onClicked: root.showSection(parent.modelData) }
          }
        }
      }

      Item {
        id: main
        anchors {
          top: header.bottom; topMargin: Style.spacing.panelGap
          left: side.right; leftMargin: Style.spacing.panelGap
          right: parent.right
          bottom: footer.top; bottomMargin: Style.spacing.md
        }

        ListView {
          id: list
          anchors.fill: parent
          visible: !root.showSettings
          clip: true
          spacing: Style.space(2)
          boundsBehavior: Flickable.StopAtBounds
          model: ScriptModel { values: root.rows; objectProp: "key" }
          delegate: CursorSurface {
            id: row
            required property var modelData
            readonly property bool working: ["downloading", "sending", "active"].indexOf(modelData.status) >= 0
            readonly property bool bad: modelData.status === "error" || modelData.status === "unsure"
            width: list.width
            height: Style.space(modelData.nested ? 44 : 60)
            hasCursor: root.cursorKey === modelData.key
            foreground: root.ink

            MouseArea {
              anchors.fill: parent
              hoverEnabled: true
              onClicked: {
                root.cursorKey = row.modelData.key
                keys.forceActiveFocus()
                if (row.modelData.kind === "job") root.toggleJob(row.modelData.job)
              }
              onDoubleClicked: if (row.modelData.kind !== "job") root.activate()
            }

            Rectangle {
              id: picture
              anchors {
                left: parent.left; leftMargin: row.modelData.nested ? Style.space(30) : Style.spacing.sm
                verticalCenter: parent.verticalCenter
              }
              height: parent.height - Style.spacing.md
              width: height
              radius: Math.min(Style.cornerRadius, Style.space(6))
              color: Util.alpha(root.ink, 0.08)
              clip: true
              Label {
                anchors.centerIn: parent
                visible: thumb.status !== Image.Ready
                text: row.modelData.kind === "job" ? (row.modelData.open ? "󰅀" : "󰅂") : "󰋩"
                color: root.dim
                font.pixelSize: Style.font.icon
              }
              Image {
                id: thumb
                anchors.fill: parent
                source: row.modelData.thumb !== "" ? "file://" + row.modelData.thumb : ""
                sourceSize: Qt.size(160, 160)
                fillMode: Image.PreserveAspectCrop
                asynchronous: true
              }
            }

            Column {
              anchors {
                left: picture.right; leftMargin: Style.spacing.md
                right: tools.left; rightMargin: Style.spacing.md
                verticalCenter: parent.verticalCenter
              }
              spacing: Style.space(3)
              Label { width: parent.width; text: row.modelData.title; elide: Text.ElideMiddle }
              Label {
                width: parent.width
                text: root.detail(row.modelData)
                color: row.bad ? root.urgent : root.dim
                font.pixelSize: Style.font.caption
              }
              Rectangle {
                visible: row.working
                width: parent.width
                height: Style.space(3)
                radius: height / 2
                color: Util.alpha(root.ink, 0.15)
                Rectangle {
                  height: parent.height
                  radius: parent.radius
                  color: root.accent
                  width: parent.width * (row.modelData.kind === "job" ? row.modelData.fraction : Reupload.fraction(row.modelData))
                  Behavior on width { NumberAnimation { duration: Style.duration(180); easing.type: Easing.OutCubic } }
                }
              }
            }

            Row {
              id: tools
              anchors { right: parent.right; rightMargin: Style.spacing.sm; verticalCenter: parent.verticalCenter }
              spacing: Style.space(2)
              Repeater {
                model: Reupload.actions(row.modelData)
                Button {
                  required property string modelData
                  required property int index
                  text: root.actionLabel(modelData, row.modelData)
                  foreground: modelData === "remove" && root.armedKey === row.modelData.key ? root.urgent : root.ink
                  bordered: index === 0 && ["confirm", "retry", "send", "settle", "resume"].indexOf(modelData) >= 0
                  fontSize: Style.font.caption
                  onClicked: root.act(modelData, row.modelData)
                }
              }
              Button {
                visible: Reupload.isLink(row.modelData.page) && !row.modelData.nested
                iconText: "󰏌"
                tooltipText: strings.t("action.source")
                onClicked: root.act("source", row.modelData)
              }
            }
          }
        }

        Label {
          anchors.centerIn: parent
          width: parent.width * 0.8
          visible: !root.showSettings && root.rows.length === 0
          horizontalAlignment: Text.AlignHCenter
          wrapMode: Text.Wrap
          color: root.dim
          text: strings.t(input.text !== "" && !root.typedLink ? "empty.search" : "empty." + root.section)
        }

        Column {
          visible: root.showSettings
          width: Math.min(parent.width, Style.space(520))
          spacing: Style.spacing.md
          Label { text: strings.t("settings"); font.pixelSize: Style.font.title }
          Label { text: strings.t("settings.tgvid"); color: root.dim }
          Row {
            width: parent.width
            spacing: Style.spacing.sm
            TextField {
              id: pathInput
              width: parent.width - save.width - parent.spacing
              placeholderText: "~/tgvid/tgvid.py"
              foreground: root.ink
              onAccepted: { root.run(["config", "--tgvid", text]); keys.forceActiveFocus() }
              Keys.onEscapePressed: keys.forceActiveFocus()
            }
            Button {
              id: save
              anchors.verticalCenter: pathInput.verticalCenter
              text: strings.t("settings.save")
              bordered: true
              onClicked: pathInput.accepted()
            }
          }
          Label { visible: !root.needsSetup; text: strings.t("settings.channel"); color: root.dim }
          SearchableDropdown {
            id: channelInput
            visible: !root.needsSetup
            width: parent.width
            showLabel: false
            foreground: root.ink
            placeholderText: strings.t("channel.search")
            options: root.channelOptions
            value: root.store.config.channel || ""
            onChanged: function (id) {
              root.pickChannel(id)
              // The control has overwritten its value; show what was saved.
              value = Qt.binding(function () { return root.store.config.channel || "" })
              keys.forceActiveFocus()
            }
          }
          Label {
            visible: !root.needsSetup && text !== ""
            width: parent.width
            wrapMode: Text.Wrap
            text: lister.running ? strings.t("channel.loading")
              : root.channelsError !== "" ? root.errorText(root.channelsError) : strings.t("channel.hint")
            color: root.channelsError !== "" ? root.urgent : root.dim
            font.pixelSize: Style.font.caption
          }
          Toggle {
            width: parent.width
            label: strings.t("settings.caption")
            checked: root.store.config.caption_source === true
            onClicked: root.run(["config", "--caption-source", root.store.config.caption_source ? "off" : "on"])
          }
        }
      }

      Item {
        id: footer
        anchors { left: parent.left; right: parent.right; bottom: parent.bottom }
        height: Style.space(24)
        Label {
          anchors { left: parent.left; right: diskLabel.left; rightMargin: Style.spacing.md; verticalCenter: parent.verticalCenter }
          text: root.failure !== "" ? root.errorText(root.failure)
            : root.needsSetup ? strings.t("setup")
            : root.channelName !== "" ? "󰒊  " + root.channelName : strings.t("channel.none")
          color: root.failure !== "" || root.needsSetup ? root.urgent : root.dim
          font.pixelSize: Style.font.caption
          MouseArea { anchors.fill: parent; onClicked: root.showSettings = true }
        }
        Label {
          id: diskLabel
          anchors { right: parent.right; verticalCenter: parent.verticalCenter }
          text: strings.t("disk").arg(root.sizeText(root.stagedBytes)).arg(root.sizeText(root.freeBytes))
          color: root.dim
          font.pixelSize: Style.font.caption
        }
      }
    }
  }

  onShowSettingsChanged: {
    if (!showSettings) return
    pathInput.text = store.config.tgvid || ""
    loadChannels()
  }
  // A new tgvid may belong to another account.
  readonly property string tgvidPath: store.config.tgvid || ""
  onTgvidPathChanged: if (showSettings) loadChannels()
  Component.onCompleted: keys.forceActiveFocus()
}
