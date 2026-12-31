import Foundation

enum PlaySession {
    case offline
    #if XINGQI_ONLINE
    case online(callback: String, cookies: String, scriptCookies: String)
    #endif
}

#if XINGQI_ONLINE
enum LoginPolicy {
    static let start = URL(string: "https://account.100bt.com/game/auth/login.html?gameName=aola&redirect=https%3A%2F%2Faola.100bt.com%2Fplay%2Fplay.html%3FwebLogin_src%3D%26webLogin_site%3D&action=login&platform=100bt&showReturn=false")!
    static let desktopAgent = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0.0.0 Safari/537.36"

    static func allows(_ url: URL) -> Bool {
        guard let components = URLComponents(url: url, resolvingAgainstBaseURL: false),
              components.scheme?.lowercased() == "https",
              components.user == nil, components.password == nil,
              components.port == nil || components.port == 443,
              let host = components.percentEncodedHost?.lowercased() else { return false }
        return host == "account.100bt.com" || host == "aola.100bt.com"
    }

    static func callback(_ url: URL) -> URL? {
        guard allows(url), url.host?.lowercased() == "aola.100bt.com",
              var parts = URLComponents(url: url, resolvingAgainstBaseURL: false),
              parts.percentEncodedPath == "/play/play.html" || parts.percentEncodedPath == "/play/",
              url.absoluteString.utf8.count <= 8 * 1024 else { return nil }
        parts.fragment = nil
        return parts.url
    }

    static func session(at url: URL, cookies: [HTTPCookie], now: Date = Date()) -> PlaySession? {
        guard let entry = callback(url) else { return nil }
        let codes = URLComponents(url: entry, resolvingAgainstBaseURL: false)?
            .queryItems?.filter { $0.name == "code" } ?? []
        guard codes.count <= 1 else { return nil }
        var authenticated = !(codes.first?.value ?? "").isEmpty
        var seen = Set<String>()
        var transport = [String]()
        var script = [String]()
        // A more specific path shadows a less specific one, including for HttpOnly.
        for cookie in cookies.sorted(by: { $0.path.count > $1.path.count }) {
            guard ["aola.100bt.com", ".aola.100bt.com", ".100bt.com"].contains(cookie.domain.lowercased()),
                  ["/", "/play", "/play/"].contains(cookie.path),
                  cookie.expiresDate.map({ $0 > now }) ?? true,
                  !cookie.name.isEmpty,
                  cookie.name.utf8.allSatisfy({
                      (33...126).contains($0) && !"()<>@,;:\\\"/[]?={}".utf8.contains($0)
                  }),
                  cookie.value.utf8.allSatisfy({ (33...126).contains($0) && $0 != 59 }),
                  seen.insert(cookie.name).inserted else { continue }
            let pair = cookie.name + "=" + cookie.value
            transport.append(pair)
            if !cookie.isHTTPOnly { script.append(pair) }
            if ["btst_f_sessionstr", "game_auth_sid", "btst_uuid"].contains(cookie.name),
               !cookie.value.isEmpty { authenticated = true }
        }
        let header = transport.joined(separator: "; ")
        guard authenticated, header.utf8.count <= 16 * 1024 else { return nil }
        return .online(callback: entry.absoluteString, cookies: header,
                       scriptCookies: script.joined(separator: "; "))
    }
}

#if SESSION_CHECKS
// Run separately with swiftc -parse-as-library -D XINGQI_ONLINE -D SESSION_CHECKS.
@main
private enum SessionChecks {
    static func main() {
        let entry = URL(string: "https://aola.100bt.com/play/play.html")!
        precondition(LoginPolicy.allows(LoginPolicy.start))
        for url in [
            "http://aola.100bt.com/play/", "https://aola.100bt.com.other.net/play/",
            "https://account.100bt.com/play/", "https://user@aola.100bt.com/play/",
            "https://aola.100bt.com:8000/play/", "https://aola.100bt.com/play/%70lay.html"
        ] {
            precondition(LoginPolicy.callback(URL(string: url)!) == nil)
        }
        precondition(LoginPolicy.session(at: entry, cookies: []) == nil)
        let withCode = URL(string: entry.absoluteString + "?code=x%2By#private")!
        guard case let .online(callback, "", "")? = LoginPolicy.session(at: withCode, cookies: []) else {
            fatalError("Code-only callback rejected")
        }
        precondition(callback == entry.absoluteString + "?code=x%2By")

        func cookie(_ name: String, domain: String = "aola.100bt.com",
                    path: String = "/", hidden: Bool = false) -> HTTPCookie {
            let header = "\(name)=fixture; Path=\(path); Secure" + (hidden ? "; HttpOnly" : "")
            let origin = URL(string: "https://\(domain)/")!
            return HTTPCookie.cookies(withResponseHeaderFields: ["Set-Cookie": header], for: origin)[0]
        }
        let sample = [
            cookie("game_auth_sid"), cookie("game_auth_sid", path: "/play/", hidden: true),
            cookie("other", domain: "account.100bt.com"), cookie("hidden", path: "/private"),
            cookie("region")
        ]
        guard case let .online(_, all, visible)? = LoginPolicy.session(at: entry, cookies: sample) else {
            fatalError("Scoped callback rejected")
        }
        precondition(all == "game_auth_sid=fixture; region=fixture")
        precondition(visible == "region=fixture")
    }
}
#endif
#endif
