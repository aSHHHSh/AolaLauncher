#if XINGQI_ONLINE
import UIKit
import WebKit

final class LoginViewController: UIViewController, WKNavigationDelegate {
    private let status = Theme.label("", size: 14, color: Theme.mist)
    private let browser: WKWebView = {
        let config = WKWebViewConfiguration()
        config.websiteDataStore = .nonPersistent()
        config.defaultWebpagePreferences.preferredContentMode = .desktop
        let view = WKWebView(frame: .zero, configuration: config)
        view.customUserAgent = LoginPolicy.desktopAgent
        return view
    }()
    private var pending: URL?
    private var collecting = false
    private var ended = false

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = Theme.navy
        status.numberOfLines = 1
        status.adjustsFontSizeToFitWidth = true
        status.textAlignment = .center
        status.text = "正在打开百田账号页…"
        let back = Theme.tool("返回首页", icon: "chevron.left", action: UIAction { [weak self] _ in
            self?.router?.show(HomeViewController())
        })
        let restart = Theme.tool("清空登录信息并重试", icon: "arrow.clockwise", action: UIAction { [weak self] _ in
            self?.router?.show(LoginViewController())
        })
        let bar = UIStackView(arrangedSubviews: [back, status, restart])
        let stack = UIStackView(arrangedSubviews: [bar, browser])
        stack.axis = .vertical
        stack.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(stack)
        let safe = view.safeAreaLayoutGuide
        NSLayoutConstraint.activate([
            stack.topAnchor.constraint(equalTo: safe.topAnchor),
            stack.bottomAnchor.constraint(equalTo: safe.bottomAnchor),
            stack.leadingAnchor.constraint(equalTo: safe.leadingAnchor),
            stack.trailingAnchor.constraint(equalTo: safe.trailingAnchor)
        ])
        browser.navigationDelegate = self
        browser.load(URLRequest(url: LoginPolicy.start, cachePolicy: .reloadIgnoringLocalCacheData,
                                timeoutInterval: 25))
    }

    func clearSession() {
        ended = true
        collecting = false
        pending = nil
        browser.navigationDelegate = nil
        browser.stopLoading()
        browser.configuration.websiteDataStore.removeData(
            ofTypes: WKWebsiteDataStore.allWebsiteDataTypes(), modifiedSince: .distantPast,
            completionHandler: {}
        )
    }

    func webView(_ webView: WKWebView, decidePolicyFor action: WKNavigationAction,
                 decisionHandler: @escaping (WKNavigationActionPolicy) -> Void) {
        guard !ended, pending == nil, let url = action.request.url else {
            decisionHandler(.cancel)
            return
        }
        if action.targetFrame?.isMainFrame == false {
            // The official sign-in page may use a separate HTTPS verification frame.
            decisionHandler(url.scheme == "https" || url.absoluteString == "about:blank" ? .allow : .cancel)
            return
        }
        guard LoginPolicy.allows(url) else {
            status.text = "已拦截外部跳转，请使用百田账号登录"
            decisionHandler(.cancel)
            return
        }
        if action.targetFrame == nil {
            decisionHandler(.cancel)
            webView.load(action.request)
            return
        }
        decisionHandler(.allow)
    }

    func webView(_ webView: WKWebView, decidePolicyFor response: WKNavigationResponse,
                 decisionHandler: @escaping (WKNavigationResponsePolicy) -> Void) {
        if response.isForMainFrame {
            guard let http = response.response as? HTTPURLResponse,
                  let url = http.url, LoginPolicy.allows(url), (200..<300).contains(http.statusCode) else {
                status.text = "登录页响应异常，请刷新重试"
                decisionHandler(.cancel)
                return
            }
        }
        decisionHandler(.allow)
    }

    func webView(_ webView: WKWebView, didCommit navigation: WKNavigation!) {
        guard !ended, let url = webView.url else { return }
        guard let entry = LoginPolicy.callback(url) else {
            status.text = "百田账号登录  ·  " + (url.host ?? "")
            return
        }
        // Accept only the committed main-frame page. A pop-up or iframe alone cannot sign in.
        pending = entry
        status.text = "正在核对游戏会话…"
        resumeIfNeeded()
    }

    func resumeIfNeeded() {
        guard !ended, isActive, !collecting, pending != nil else { return }
        collecting = true
        collect(attempt: 0)
    }

    private func collect(attempt: Int) {
        browser.configuration.websiteDataStore.httpCookieStore.getAllCookies { [weak self] cookies in
            guard let self, !self.ended, let entry = self.pending else { return }
            guard self.isActive else {
                self.collecting = false
                return
            }
            if let session = LoginPolicy.session(at: entry, cookies: cookies) {
                self.router?.show(GameViewController(session: session))
            } else if attempt < 12 {
                DispatchQueue.main.asyncAfter(deadline: .now() + 0.25) { [weak self] in
                    guard let self, !self.ended, self.pending != nil else { return }
                    self.collect(attempt: attempt + 1)
                }
            } else {
                self.pending = nil
                self.collecting = false
                self.status.text = "未收到可用的登录信息，请刷新重新登录"
            }
        }
    }

    private func reportFailure(_ error: Error) {
        guard pending == nil, (error as NSError).code != NSURLErrorCancelled else { return }
        status.text = "无法加载登录页，请检查网络后刷新"
    }

    func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!,
                 withError error: Error) {
        reportFailure(error)
    }

    func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: Error) {
        reportFailure(error)
    }

    func webViewWebContentProcessDidTerminate(_ webView: WKWebView) {
        clearSession()
        status.text = "网页进程已关闭，请刷新重试"
    }
}
#endif
