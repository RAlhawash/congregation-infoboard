sub init()
    m.top.functionName = "pollLoop"
end sub

sub pollLoop()
    etag = ""
    port = CreateObject("roMessagePort")

    while true
        baseUrl = m.top.serverUrl
        intervalMs = m.top.pollIntervalMs
        if intervalMs < 1000 then intervalMs = 3000

        if baseUrl <> invalid and baseUrl <> ""
            ' Strip trailing slash if present
            if Right(baseUrl, 1) = "/"
                baseUrl = Left(baseUrl, Len(baseUrl) - 1)
            end if

            url = baseUrl + "/api/board"
            xfer = CreateObject("roUrlTransfer")
            xfer.SetUrl(url)
            xfer.SetPort(port)
            xfer.EnableEncodings(true)

            if etag <> ""
                xfer.AddHeader("If-None-Match", etag)
            end if

            if xfer.AsyncGetToString()
                msg = Wait(5000, port)
                if Type(msg) = "roUrlEvent"
                    code = msg.GetResponseCode()
                    if code = 200
                        headers = msg.GetResponseHeaders()
                        if headers <> invalid
                            if headers["etag"] <> invalid
                                etag = headers["etag"]
                            else if headers["ETag"] <> invalid
                                etag = headers["ETag"]
                            end if
                        end if

                        parsed = ParseJson(msg.GetString())
                        if parsed <> invalid
                            m.top.boardData = parsed
                            m.top.connectionStatus = "online"
                        else
                            m.top.connectionStatus = "error"
                        end if
                    else if code = 304
                        m.top.connectionStatus = "online"
                    else
                        m.top.connectionStatus = "error"
                    end if
                else
                    xfer.AsyncCancel()
                    m.top.connectionStatus = "offline"
                end if
            else
                m.top.connectionStatus = "offline"
            end if
        else
            m.top.connectionStatus = "unconfigured"
        end if

        Sleep(intervalMs)
    end while
end sub
