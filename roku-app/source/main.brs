sub Main(args as Dynamic)
    screen = CreateObject("roSGScreen")
    m.port = CreateObject("roMessagePort")
    screen.SetMessagePort(m.port)

    scene = screen.CreateScene("MainScene")

    ' Allow overriding the server URL via ECP launch param:
    ' POST http://<roku-ip>:8060/launch/dev?server=http://192.168.1.50:8080
    if args <> invalid and args.server <> invalid and args.server <> ""
        scene.serverUrl = args.server
    end if

    screen.Show()

    while true
        msg = wait(0, m.port)
        msgType = type(msg)
        if msgType = "roSGScreenEvent"
            if msg.IsScreenClosed() then return
        end if
    end while
end sub
