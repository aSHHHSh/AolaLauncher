import UIKit

@main
final class AppDelegate: UIResponder, UIApplicationDelegate {
    func application(_ application: UIApplication,
                     configurationForConnecting session: UISceneSession,
                     options: UIScene.ConnectionOptions) -> UISceneConfiguration {
        let config = UISceneConfiguration(name: nil, sessionRole: session.role)
        config.delegateClass = SceneDelegate.self
        return config
    }
}

final class SceneDelegate: UIResponder, UIWindowSceneDelegate {
    var window: UIWindow?
    private let curtain = UIView()

    func scene(_ scene: UIScene, willConnectTo session: UISceneSession,
               options connectionOptions: UIScene.ConnectionOptions) {
        guard let scene = scene as? UIWindowScene else { return }
        let window = UIWindow(windowScene: scene)
        window.overrideUserInterfaceStyle = .dark
        self.window = window
        window.rootViewController = HomeViewController()
        window.makeKeyAndVisible()
    }

    func show(_ screen: UIViewController) {
        closeCurrentScreen()
        window?.rootViewController = screen
    }

    private func closeCurrentScreen() {
        (window?.rootViewController as? GameViewController)?.shutdown()
        #if XINGQI_ONLINE
        (window?.rootViewController as? LoginViewController)?.clearSession()
        #endif
    }

    func sceneWillResignActive(_ scene: UIScene) {
        guard let window else { return }
        (window.rootViewController as? GameViewController)?.setActive(false)
        // Hide login and game content in the app switcher.
        curtain.backgroundColor = Theme.navy
        curtain.frame = window.bounds
        curtain.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        window.addSubview(curtain)
    }

    func sceneDidBecomeActive(_ scene: UIScene) {
        curtain.removeFromSuperview()
        (window?.rootViewController as? GameViewController)?.setActive(true)
        #if XINGQI_ONLINE
        (window?.rootViewController as? LoginViewController)?.resumeIfNeeded()
        #endif
    }

    func sceneDidDisconnect(_ scene: UIScene) {
        closeCurrentScreen()
        curtain.removeFromSuperview()
        window = nil
    }
}

extension UIViewController {
    var router: SceneDelegate? { view.window?.windowScene?.delegate as? SceneDelegate }
    var isActive: Bool { view.window?.windowScene?.activationState == .foregroundActive }
}

enum Theme {
    static let navy = UIColor(red: 0.031, green: 0.075, blue: 0.169, alpha: 1)
    static let mint = UIColor(red: 0.392, green: 0.918, blue: 0.839, alpha: 1)
    static let mist = UIColor(red: 0.72, green: 0.80, blue: 0.94, alpha: 1)

    static func label(_ text: String, size: CGFloat, color: UIColor = .white,
                      weight: UIFont.Weight = .regular) -> UILabel {
        let label = UILabel()
        label.text = text
        label.textColor = color
        label.font = .systemFont(ofSize: size, weight: weight)
        label.numberOfLines = 0
        return label
    }

    static func button(_ title: String, icon: String, primary: Bool = false) -> UIButton {
        var style = UIButton.Configuration.filled()
        style.title = title
        style.image = UIImage(systemName: icon)
        style.imagePadding = 8
        style.cornerStyle = .large
        style.baseForegroundColor = primary ? navy : .white
        style.baseBackgroundColor = primary ? mint : .white.withAlphaComponent(0.10)
        let button = UIButton(configuration: style)
        button.heightAnchor.constraint(greaterThanOrEqualToConstant: 46).isActive = true
        return button
    }

    static func tool(_ title: String, icon: String, action: UIAction) -> UIButton {
        var style = UIButton.Configuration.plain()
        style.image = UIImage(systemName: icon)
        style.baseForegroundColor = mint
        style.contentInsets = .zero
        let button = UIButton(configuration: style)
        button.addAction(action, for: .touchUpInside)
        button.frame = CGRect(x: 0, y: 0, width: 44, height: 44)
        button.accessibilityLabel = title
        button.widthAnchor.constraint(equalToConstant: 44).isActive = true
        button.heightAnchor.constraint(equalToConstant: 44).isActive = true
        return button
    }
}

final class HomeViewController: UIViewController {
    private let sky = CAGradientLayer()

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = Theme.navy
        sky.type = .radial
        sky.colors = [UIColor(red: 0.16, green: 0.22, blue: 0.51, alpha: 1).cgColor,
                      Theme.navy.cgColor]
        sky.startPoint = CGPoint(x: 0.21, y: 0.42)
        sky.endPoint = CGPoint(x: 0.86, y: 1.3)
        view.layer.addSublayer(sky)

        let mark = UIImageView(image: UIImage(systemName: "sparkles"))
        mark.tintColor = Theme.mint
        mark.contentMode = .scaleAspectFit
        mark.heightAnchor.constraint(equalToConstant: 48).isActive = true
        let title = Theme.label("星启", size: 42, weight: .bold)
        title.accessibilityTraits = .header
        let brand = UIStackView(arrangedSubviews: [
            mark, title, Theme.label("奥拉星社区登录器", size: 16, color: Theme.mist)
        ])
        brand.alignment = .leading
        brand.axis = .vertical
        brand.spacing = 8

        let local = Theme.button("离线体验", icon: "play.fill", primary: true)
        local.addAction(UIAction { [weak self] _ in
            self?.router?.show(GameViewController(session: .offline))
        }, for: .touchUpInside)
        #if XINGQI_ONLINE
        let online = Theme.button("百田账号登录", icon: "person.crop.circle")
        online.addAction(UIAction { [weak self] _ in
            self?.router?.show(LoginViewController())
        }, for: .touchUpInside)
        let caption = "通过百田官方网页登录。退出游戏后，本次登录信息会被清除。"
        #else
        let online = Theme.button("在线登录待授权", icon: "lock.fill")
        online.isEnabled = false
        let caption = "当前仅播放内置测试动画，无需登录或连接游戏服务器。"
        #endif
        let actions = UIStackView(arrangedSubviews: [
            local, online, Theme.label(caption, size: 14, color: Theme.mist)
        ])
        actions.axis = .vertical
        actions.spacing = 12
        let content = UIStackView(arrangedSubviews: [brand, actions])
        content.distribution = .fillEqually
        content.spacing = 20
        content.alignment = .center
        let note = Theme.label("非官方项目  ·  免费使用", size: 12, color: Theme.mist)
        let safe = view.safeAreaLayoutGuide
        let items: [UIView] = [content, note]
        for item in items {
            item.translatesAutoresizingMaskIntoConstraints = false
            view.addSubview(item)
        }
        let preferredWidth = content.widthAnchor.constraint(equalTo: safe.widthAnchor, multiplier: 0.84)
        preferredWidth.priority = .defaultHigh
        NSLayoutConstraint.activate([
            content.centerXAnchor.constraint(equalTo: safe.centerXAnchor),
            content.centerYAnchor.constraint(equalTo: safe.centerYAnchor, constant: -12),
            content.widthAnchor.constraint(lessThanOrEqualToConstant: 740),
            preferredWidth,
            note.centerXAnchor.constraint(equalTo: safe.centerXAnchor),
            note.bottomAnchor.constraint(equalTo: safe.bottomAnchor, constant: -12)
        ])
    }

    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        sky.frame = view.bounds
    }
}
