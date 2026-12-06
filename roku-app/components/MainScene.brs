sub init()
    m.bgRect = m.top.findNode("bgRect")
    m.headerGroup = m.top.findNode("headerGroup")
    m.congLabel = m.top.findNode("congLabel")
    m.clockLabel = m.top.findNode("clockLabel")

    m.textGroup = m.top.findNode("textGroup")
    m.badgeLabel = m.top.findNode("badgeLabel")
    m.headlineLabel = m.top.findNode("headlineLabel")
    m.messageLabel = m.top.findNode("messageLabel")
    m.rowsGroup = m.top.findNode("rowsGroup")
    m.slidePoster = m.top.findNode("slidePoster")
    m.liveGroup = m.top.findNode("liveGroup")
    m.cmClockLabel = m.top.findNode("cmClockLabel")
    m.cmLowerGroup = m.top.findNode("cmLowerGroup")
    m.liveSectionLabel = m.top.findNode("liveSectionLabel")
    m.liveTitleLabel = m.top.findNode("liveTitleLabel")
    m.liveSpeakerLabel = m.top.findNode("liveSpeakerLabel")
    m.liveTimerLabel = m.top.findNode("liveTimerLabel")
    m.livePausedLabel = m.top.findNode("livePausedLabel")
    m.nextSectionLabel = m.top.findNode("nextSectionLabel")
    m.nextTitleLabel = m.top.findNode("nextTitleLabel")
    m.nextSpeakerLabel = m.top.findNode("nextSpeakerLabel")
    m.stageCueGroup = m.top.findNode("stageCueGroup")
    m.stageCueLabel = m.top.findNode("stageCueLabel")

    m.progressFill = m.top.findNode("progressFill")
    m.progressAnim = m.top.findNode("progressAnim")
    m.footerLabel = m.top.findNode("footerLabel")
    m.statusLabel = m.top.findNode("statusLabel")
    m.rotateTimer = m.top.findNode("rotateTimer")
    m.clockTimer = m.top.findNode("clockTimer")
    m.liveTickTimer = m.top.findNode("liveTickTimer")

    m.rowNodes = []
    for i = 0 to 7
        m.rowNodes.Push({
            group: m.top.findNode("row" + i.ToStr()),
            label: m.top.findNode("row" + i.ToStr() + "Label"),
            value: m.top.findNode("row" + i.ToStr() + "Value")
        })
    end for

    m.pollIntervalMs = 3000
    m.slides = []
    m.slideIndex = 0
    m.slideDuration = 10
    m.accentColor = "0xEDEDEDFF"
    m.textColor = "0xEDEDEDFF"
    m.congregation = "InfoBoard"
    m.liveMode = invalid
    m.liveRemaining = 0
    m.overtimeFlash = false

    m.rotateTimer.observeField("fire", "onRotateTimer")
    m.clockTimer.observeField("fire", "updateClock")
    m.liveTickTimer.observeField("fire", "onLiveTick")
    updateClock()
    m.clockTimer.control = "start"

    configUrl = ""
    rawConfig = ReadAsciiFile("pkg:/source/config.json")
    if rawConfig <> ""
        cfg = ParseJson(rawConfig)
        if cfg <> invalid
            if cfg.server_url <> invalid then configUrl = cfg.server_url
            if cfg.poll_interval_ms <> invalid then m.pollIntervalMs = cfg.poll_interval_ms
        end if
    end if

    m.fetchTask = CreateObject("roSGNode", "FetchBoardTask")
    m.fetchTask.pollIntervalMs = m.pollIntervalMs
    m.fetchTask.observeField("boardData", "onBoardDataChanged")
    m.fetchTask.observeField("connectionStatus", "onStatusChanged")

    if m.top.serverUrl <> ""
        m.fetchTask.serverUrl = m.top.serverUrl
    else
        m.fetchTask.serverUrl = configUrl
    end if

    m.messageLabel.text = m.fetchTask.serverUrl
    m.fetchTask.control = "RUN"
    m.top.setFocus(true)
end sub

sub updateClock()
    dt = CreateObject("roDateTime")
    dt.ToLocalTime()
    hour = dt.GetHours()
    minute = dt.GetMinutes()
    ampm = "AM"
    if hour >= 12
        ampm = "PM"
        if hour > 12 then hour = hour - 12
    else if hour = 0
        hour = 12
    end if
    minStr = minute.ToStr()
    if minute < 10 then minStr = "0" + minStr
    timeOnly = hour.ToStr() + ":" + minStr + " " + ampm
    dateStr = dt.AsDateString("short-month-no-weekday")
    m.clockLabel.text = dateStr + "  ·  " + timeOnly
    m.cmClockLabel.text = timeOnly
end sub

sub onServerUrlChanged()
    if m.fetchTask <> invalid and m.top.serverUrl <> ""
        m.fetchTask.serverUrl = m.top.serverUrl
    end if
end sub

function toRokuColor(hexStr as Dynamic, fallback as String) as String
    if hexStr = invalid or (Type(hexStr) <> "String" and Type(hexStr) <> "roString")
        return fallback
    end if
    s = hexStr.Trim()
    if Left(s, 1) = "#" and Len(s) = 7
        return "0x" + Mid(s, 2, 6) + "FF"
    else if Left(s, 2) = "0x" and Len(s) = 10
        return s
    end if
    return fallback
end function

sub onBoardDataChanged()
    data = m.fetchTask.boardData
    if data = invalid then return

    bgColor = toRokuColor(data.bg_color, "0x0A0A0AFF")
    m.textColor = toRokuColor(data.text_color, "0xEDEDEDFF")
    m.accentColor = toRokuColor(data.accent_color, "0xEDEDEDFF")

    m.bgRect.color = bgColor
    m.congLabel.color = m.textColor
    m.headlineLabel.color = m.textColor
    m.messageLabel.color = m.textColor
    m.progressFill.color = m.accentColor
    m.badgeLabel.color = m.accentColor

    if data.congregation <> invalid and data.congregation <> ""
        m.congregation = data.congregation
        m.congLabel.text = m.congregation
    end if

    if data.slide_duration_sec <> invalid
        dur = Int(data.slide_duration_sec)
        if dur < 4 then dur = 4
        m.slideDuration = dur
    end if

    if data.slides <> invalid and Type(data.slides) = "roArray" and data.slides.Count() > 0
        m.slides = data.slides
    else
        m.slides = [{
            kind: "text",
            badge: "INFOBOARD",
            headline: data.headline,
            body: data.message
        }]
    end if

    if m.slideIndex >= m.slides.Count()
        m.slideIndex = 0
    end if

    m.liveMode = data.live_mode
    if m.liveMode <> invalid and m.liveMode.active = true
        m.liveRemaining = Int(m.liveMode.remaining_sec)
        m.rotateTimer.control = "stop"
        m.progressAnim.control = "stop"
        renderLiveMode()
        if m.liveMode.running = true
            m.liveTickTimer.control = "start"
        else
            m.liveTickTimer.control = "stop"
        end if
    else
        m.liveTickTimer.control = "stop"
        m.liveGroup.visible = false
        m.footerLabel.visible = true
        m.statusLabel.visible = true
        renderCurrentSlide()
        restartRotationTimer()
    end if
end sub

function formatCountdown(sec as Integer) as String
    prefix = ""
    s = sec
    if s < 0
        prefix = "+"
        s = -s
    end if
    mins = Int(s / 60)
    secs = s mod 60
    minStr = mins.ToStr()
    if mins < 10 then minStr = "0" + minStr
    secStr = secs.ToStr()
    if secs < 10 then secStr = "0" + secStr
    return prefix + minStr + ":" + secStr
end function

sub updateLiveTimerDisplay()
    if m.liveMode = invalid then return
    m.liveTimerLabel.text = formatCountdown(m.liveRemaining)

    if m.liveRemaining < 0
        m.overtimeFlash = not m.overtimeFlash
        if m.overtimeFlash
            m.liveTimerLabel.color = "0xEF4444FF"
            m.liveTimerLabel.opacity = 1.0
        else
            m.liveTimerLabel.color = "0xEF4444FF"
            m.liveTimerLabel.opacity = 0.25
        end if
        m.progressFill.color = "0xEF4444FF"
    else if m.liveRemaining <= 120
        m.liveTimerLabel.opacity = 1.0
        m.liveTimerLabel.color = "0xF59E0BFF"
        m.progressFill.color = "0xF59E0BFF"
    else
        m.liveTimerLabel.opacity = 1.0
        m.liveTimerLabel.color = m.textColor
        m.progressFill.color = m.accentColor
    end if

    dur = Int(m.liveMode.duration_sec)
    if dur < 1 then dur = 60
    pct = (dur - m.liveRemaining) / dur
    if pct < 0.0 then pct = 0.0
    if pct > 1.0 then pct = 1.0
    m.progressFill.width = Int(pct * 1700)
end sub

sub renderLiveMode()
    if m.liveMode = invalid then return
    m.slidePoster.visible = false
    m.textGroup.visible = false
    m.headerGroup.visible = false
    m.footerLabel.visible = false
    m.statusLabel.visible = false
    m.liveGroup.visible = true

    m.liveSectionLabel.color = m.accentColor
    m.liveSectionLabel.text = "RUNNING"

    m.liveTitleLabel.color = m.textColor
    if m.liveMode.title <> invalid then m.liveTitleLabel.text = m.liveMode.title else m.liveTitleLabel.text = ""
    if m.liveMode.speaker <> invalid then m.liveSpeakerLabel.text = m.liveMode.speaker else m.liveSpeakerLabel.text = ""

    np = m.liveMode.next_part
    if np <> invalid and np.title <> invalid and np.title <> ""
        nSec = "NEXT"
        if np.duration_min <> invalid and Int(np.duration_min) > 0 then nSec = "NEXT  ·  " + Int(np.duration_min).ToStr() + "M"
        m.nextSectionLabel.text = nSec
        m.nextTitleLabel.text = np.title
        if np.speaker <> invalid then m.nextSpeakerLabel.text = np.speaker else m.nextSpeakerLabel.text = ""
    else
        m.nextSectionLabel.text = "NEXT"
        m.nextTitleLabel.text = "End of Meeting"
        m.nextSpeakerLabel.text = ""
    end if

    m.livePausedLabel.visible = (m.liveMode.running <> true)

    if m.liveMode.stage_cue <> invalid and m.liveMode.stage_cue <> ""
        m.stageCueLabel.text = UCase(m.liveMode.stage_cue)
        m.stageCueGroup.visible = true
        m.cmLowerGroup.visible = false
    else
        m.stageCueGroup.visible = false
        m.cmLowerGroup.visible = true
    end if

    updateLiveTimerDisplay()
end sub

sub onLiveTick()
    if m.liveMode = invalid or m.liveMode.active <> true or m.liveMode.running <> true
        m.liveTickTimer.control = "stop"
        return
    end if
    m.liveRemaining = m.liveRemaining - 1
    updateLiveTimerDisplay()
end sub

sub renderCurrentSlide()
    if m.slides = invalid or m.slides.Count() = 0 then return
    slide = m.slides[m.slideIndex]
    if slide = invalid then return

    m.statusLabel.text = (m.slideIndex + 1).ToStr() + " / " + m.slides.Count().ToStr()

    if slide.kind = "image" and slide.image_url <> invalid and slide.image_url <> ""
        m.headerGroup.visible = false
        m.textGroup.visible = false
        if slide.headline <> invalid then m.footerLabel.text = slide.headline else m.footerLabel.text = m.congregation
        m.slidePoster.uri = slide.image_url
        m.slidePoster.visible = true
        return
    end if

    m.slidePoster.visible = false
    m.headerGroup.visible = true
    m.textGroup.visible = true
    m.footerLabel.text = m.congregation

    badge = "INFOBOARD"
    if slide.badge <> invalid and slide.badge <> "" then badge = slide.badge
    m.badgeLabel.text = badge

    if slide.headline <> invalid
        m.headlineLabel.text = slide.headline
    else
        m.headlineLabel.text = ""
    end if

    if slide.rows <> invalid and Type(slide.rows) = "roArray" and slide.rows.Count() > 0
        m.messageLabel.visible = false
        m.rowsGroup.visible = true
        rowCount = slide.rows.Count()
        for i = 0 to 7
            rn = m.rowNodes[i]
            if i < rowCount
                item = slide.rows[i]
                rn.group.visible = true
                rn.value.color = m.textColor
                if item.label <> invalid then rn.label.text = item.label else rn.label.text = ""
                if item.value <> invalid then rn.value.text = item.value else rn.value.text = ""
            else
                rn.group.visible = false
            end if
        end for
    else
        m.rowsGroup.visible = false
        m.messageLabel.visible = true
        if slide.body <> invalid
            m.messageLabel.text = slide.body
        else
            m.messageLabel.text = ""
        end if
    end if
end sub

sub startProgressBar()
    m.progressAnim.control = "stop"
    if m.slides.Count() > 1
        m.progressFill.width = 0
        m.progressAnim.duration = m.slideDuration
        m.progressAnim.control = "start"
    else
        m.progressFill.width = 1700
    end if
end sub

sub restartRotationTimer()
    m.rotateTimer.control = "stop"
    if m.slides.Count() > 1
        m.rotateTimer.duration = m.slideDuration
        m.rotateTimer.control = "start"
    end if
    startProgressBar()
end sub

sub onRotateTimer()
    if m.slides.Count() <= 1 then return
    m.slideIndex = (m.slideIndex + 1) mod m.slides.Count()
    renderCurrentSlide()
    startProgressBar()
end sub

function onKeyEvent(key as String, press as Boolean) as Boolean
    if not press then return false
    if m.slides.Count() <= 1 then return false

    if key = "right"
        m.slideIndex = (m.slideIndex + 1) mod m.slides.Count()
        renderCurrentSlide()
        restartRotationTimer()
        return true
    else if key = "left"
        m.slideIndex = (m.slideIndex - 1 + m.slides.Count()) mod m.slides.Count()
        renderCurrentSlide()
        restartRotationTimer()
        return true
    end if
    return false
end function

sub onStatusChanged()
    status = m.fetchTask.connectionStatus
    if status = "offline"
        m.statusLabel.text = "Reconnecting..."
    else if status = "error"
        m.statusLabel.text = "Server error"
    end if
end sub
