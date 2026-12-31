import CoreText
import UIKit

private final class StageView: UIView {
    override class var layerClass: AnyClass { CAMetalLayer.self }
    var metal: CAMetalLayer { layer as! CAMetalLayer }
    var send: ((UInt8, Double, Double) -> Void)?
    private var finger: UITouch?
    private var lastPoint = CGPoint.zero

    // Match Android's 960 × 560 fit with the spare physical pixel on the right or bottom.
    func fit(in area: CGRect, scale: CGFloat) -> Bool {
        let width = Int((area.width * scale).rounded())
        let height = Int((area.height * scale).rounded())
        guard width >= 12, height >= 7 else { return false }
        let w = min(width, (height * 12 + 3) / 7)
        let h = min(height, (width * 7 + 6) / 12)
        let frame = CGRect(x: area.minX + CGFloat((width - w) / 2) / scale,
                           y: area.minY + CGFloat((height - h) / 2) / scale,
                           width: CGFloat(w) / scale, height: CGFloat(h) / scale)
        let pixels = CGSize(width: CGFloat(min(w, 2880)), height: CGFloat(min(h, 1680)))
        guard self.frame != frame || metal.drawableSize != pixels else { return false }
        cancelTouch()
        self.frame = frame
        contentScaleFactor = scale
        metal.drawableSize = pixels
        return true
    }

    private func sendPoint(_ touch: UITouch, phase: UInt8) {
        let point = touch.location(in: self)
        guard bounds.contains(point), !bounds.isEmpty else {
            cancelTouch()
            return
        }
        lastPoint = CGPoint(x: point.x * metal.drawableSize.width / bounds.width,
                            y: point.y * metal.drawableSize.height / bounds.height)
        send?(phase, Double(lastPoint.x), Double(lastPoint.y))
    }

    func cancelTouch() {
        guard finger != nil else { return }
        finger = nil
        send?(3, Double(lastPoint.x), Double(lastPoint.y))
    }

    override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent?) {
        guard finger == nil, let touch = touches.first else { return }
        finger = touch
        sendPoint(touch, phase: 0)
    }

    override func touchesMoved(_ touches: Set<UITouch>, with event: UIEvent?) {
        guard let finger, touches.contains(finger) else { return }
        sendPoint(finger, phase: 1)
    }

    override func touchesEnded(_ touches: Set<UITouch>, with event: UIEvent?) {
        guard let finger, touches.contains(finger) else { return }
        sendPoint(finger, phase: 2)
        self.finger = nil
    }

    override func touchesCancelled(_ touches: Set<UITouch>, with event: UIEvent?) {
        cancelTouch()
    }
}

final class GameViewController: UIViewController, UITextFieldDelegate {
    private var session: PlaySession?
    private let stage = StageView()
    private let bar = UIStackView()
    private let status = Theme.label("正在准备画面…", size: 14, color: Theme.mist)
    private let input = UITextField()
    private var handle: UnsafeMutableRawPointer?
    private var displayLink: CADisplayLink?
    private var paused = false
    private var sceneActive = false
    private var ready = false
    private var closed = false
    private var playingTitle = "星启"
    private lazy var pauseButton = Theme.tool("暂停", icon: "pause.fill", action: UIAction { [weak self] _ in
        self?.togglePause()
    })

    init(session: PlaySession) {
        self.session = session
        super.init(nibName: nil, bundle: nil)
    }

    required init?(coder: NSCoder) { fatalError("Programmatic view controller") }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = Theme.navy
        view.addSubview(stage)
        stage.isUserInteractionEnabled = false
        stage.send = { [weak self] phase, x, y in
            guard let handle = self?.handle else { return }
            xq_touch(handle, phase, x, y)
        }
        let back = Theme.tool("退出并返回首页", icon: "chevron.left", action: UIAction { [weak self] _ in
            self?.router?.show(HomeViewController())
        })
        status.textAlignment = .center
        status.numberOfLines = 1
        status.adjustsFontSizeToFitWidth = true
        bar.addArrangedSubview(back)
        bar.addArrangedSubview(status)
        #if XINGQI_ONLINE
        if case .online? = session {
            bar.addArrangedSubview(Theme.tool("输入文字", icon: "keyboard", action: UIAction { [weak self] _ in
                self?.showInput()
            }))
        }
        #endif
        bar.addArrangedSubview(pauseButton)
        view.addSubview(bar)

        input.isHidden = true
        input.delegate = self
        input.borderStyle = .roundedRect
        input.backgroundColor = Theme.navy
        input.textColor = .white
        input.returnKeyType = .send
        input.placeholder = "输入文字后按发送"
        input.autocorrectionType = .no
        input.autocapitalizationType = .none
        input.rightView = Theme.tool("取消输入", icon: "xmark.circle", action: UIAction { [weak self] _ in
            self?.hideInput()
        })
        input.rightViewMode = .always
        input.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(input)
        let safe = view.safeAreaLayoutGuide
        NSLayoutConstraint.activate([
            input.leadingAnchor.constraint(equalTo: safe.leadingAnchor),
            input.trailingAnchor.constraint(equalTo: safe.trailingAnchor),
            input.bottomAnchor.constraint(equalTo: view.keyboardLayoutGuide.topAnchor),
            input.heightAnchor.constraint(equalToConstant: 46)
        ])
    }

    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        setActive(isActive)
    }

    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        let safe = view.safeAreaLayoutGuide.layoutFrame
        let (top, content) = safe.divided(atDistance: 44, from: .minYEdge)
        bar.frame = top
        guard !closed, sceneActive else { return }
        let changed = stage.fit(in: content, scale: view.window?.screen.scale ?? view.contentScaleFactor)
        let size = stage.metal.drawableSize
        if let handle, changed {
            xq_resize(handle, UInt32(size.width), UInt32(size.height))
        } else if handle == nil, !stage.bounds.isEmpty {
            start()
        }
    }

    private func start() {
        guard let session, !closed else { return }
        self.session = nil
        let metal = stage.metal
        let width = UInt32(metal.drawableSize.width)
        let height = UInt32(metal.drawableSize.height)
        let layer = Unmanaged.passUnretained(metal).toOpaque()
        switch session {
        case .offline:
            playingTitle = "离线体验  ·  轻触或拖动改变背景颜色"
            handle = xq_create(layer, width, height, "", "", "")
        #if XINGQI_ONLINE
        case let .online(callback, cookies, visible):
            handle = xq_create(layer, width, height, callback, cookies, visible)
            let font = CTFontCreateWithName("PingFangSC-Regular" as CFString, 16, nil)
            if let handle, let url = CTFontCopyAttribute(font, kCTFontURLAttribute) as? URL, url.isFileURL {
                xq_font(handle, url.path)
            }
        #endif
        }
        guard handle != nil else {
            fail("无法启动 Metal 渲染，请返回首页重试")
            return
        }
        let link = CADisplayLink(target: self, selector: #selector(frame(_:)))
        link.preferredFramesPerSecond = 60
        link.add(to: .main, forMode: .common)
        displayLink = link
        updatePlayback()
    }

    @objc private func frame(_ link: CADisplayLink) {
        guard sceneActive, !paused, let handle else { return }
        switch xq_frame(handle) {
        case 0: break
        case 1:
            if !ready {
                ready = true
                status.text = playingTitle
                stage.isUserInteractionEnabled = true
            }
        case 2: showInput()
        case 3: hideInput()
        case -1: fail("游戏入口加载失败，请检查网络后重新登录")
        case -3: fail("登录已失效，请返回首页重新登录")
        default: fail("引擎运行中断，请返回首页重试")
        }
    }

    func setActive(_ active: Bool) {
        guard !closed else { return }
        sceneActive = active
        if active {
            view.setNeedsLayout()
            view.layoutIfNeeded()
        }
        updatePlayback()
    }

    private func togglePause() {
        guard !closed else { return }
        paused.toggle()
        pauseButton.configuration?.image = UIImage(systemName: paused ? "play.fill" : "pause.fill")
        pauseButton.accessibilityLabel = paused ? "继续" : "暂停"
        status.text = paused ? "已暂停" : (ready ? playingTitle : "正在准备画面…")
        updatePlayback()
    }

    private func updatePlayback() {
        let suspended = paused || !sceneActive
        if suspended {
            stage.cancelTouch()
            hideInput()
        }
        stage.isUserInteractionEnabled = ready && !suspended
        displayLink?.isPaused = suspended
        if let handle { xq_pause(handle, suspended) }
    }

    private func showInput() {
        guard !closed, !paused, sceneActive else { return }
        input.isHidden = false
        input.becomeFirstResponder()
    }

    private func hideInput() {
        input.resignFirstResponder()
        input.text = nil
        input.isHidden = true
    }

    func textFieldShouldReturn(_ textField: UITextField) -> Bool {
        guard textField.markedTextRange == nil, let handle else { return false }
        let text = textField.text ?? ""
        guard !text.utf8.contains(0), text.utf8.count <= 16 * 1024 else {
            status.text = "文字过长或含有不支持的字符"
            return false
        }
        status.text = playingTitle
        xq_text(handle, text, true)
        hideInput()
        return false
    }

    private func fail(_ message: String) {
        shutdown()
        status.text = message
        pauseButton.isHidden = true
        stage.isHidden = true
    }

    func shutdown() {
        guard !closed else { return }
        closed = true
        displayLink?.invalidate()
        displayLink = nil
        stage.cancelTouch()
        stage.isUserInteractionEnabled = false
        hideInput()
        if let handle {
            xq_destroy(handle)
            self.handle = nil
        }
        session = nil
    }
}
