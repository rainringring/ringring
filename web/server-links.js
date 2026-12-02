const shareAddressKey = "rust-chat-share-address";

function isLoopback(hostname) {
    return hostname === "localhost" || hostname.endsWith(".localhost") ||
        hostname === "[::1]" || /^127(?:\.\d{1,3}){3}$/.test(hostname);
}

function chatAddress(value) {
    const input = value.trim();
    if (!input || /[\s\\@?#]/u.test(input) || input.startsWith("/")) return null;
    const absolute = /^https?:\/\/[^/]/i.test(input);
    if (!absolute && input.includes("://")) return null;
    try {
        const target = new URL(absolute ? input : "https://" + input);
        if (!["/", "/chat", "/chat/"].includes(target.pathname) || target.port === "0") return null;
        if (!absolute && isLoopback(target.hostname)) {
            // Parse again with HTTP to preserve an explicitly supplied port like 443.
            return new URL("/chat", new URL("http://" + input));
        }
        return new URL("/chat", target);
    } catch {
        return null;
    }
}

function feedback(element, message = "", error = false) {
    element.textContent = message;
    element.dataset.error = String(error);
}

export function initServerLinks() {
    const byId = (id) => document.getElementById(id);
    const current = new URL("/chat", location.origin);
    const connectAddress = byId("connect-server-address");
    const connectStatus = byId("connect-server-status");
    const shareDialog = byId("share-server-dialog");
    const shareAddress = byId("share-server-address");
    const shareHint = byId("share-address-hint");
    const shareStatus = byId("share-server-status");
    const shareResult = byId("share-result");
    const shareUrl = byId("share-url");
    const invalidAddress = "请输入服务器域名，或包含协议和端口的聊天地址。";
    const defaultShareAddress = isLoopback(current.hostname) ? "" : current.origin;

    byId("active-server").textContent = "当前服务器 · " + current.host;
    connectAddress.addEventListener("input", () => feedback(connectStatus));
    byId("connect-server-form").addEventListener("submit", (event) => {
        event.preventDefault();
        const target = chatAddress(connectAddress.value);
        if (!target) return feedback(connectStatus, invalidAddress, true);
        if (target.origin === current.origin) {
            feedback(connectStatus, "已连接此服务器，请登录或注册。");
            byId("username").focus();
            return;
        }
        // The destination loads its own login page and session in its own browser origin.
        location.assign(target.href);
    });

    function updateShareAddress() {
        const target = chatAddress(shareAddress.value);
        shareHint.hidden = !(target ? isLoopback(target.hostname) : isLoopback(current.hostname));
        shareResult.hidden = true;
        feedback(shareStatus);
    }

    byId("share-server").addEventListener("click", () => {
        shareAddress.value = defaultShareAddress;
        try {
            const saved = localStorage.getItem(shareAddressKey);
            if (saved && chatAddress(saved)) shareAddress.value = saved;
        } catch {}
        updateShareAddress();
        shareDialog.showModal();
    });
    shareAddress.addEventListener("input", updateShareAddress);
    let latestCopy;
    byId("share-server-form").addEventListener("submit", async (event) => {
        event.preventDefault();
        const target = chatAddress(shareAddress.value);
        if (!target) return feedback(shareStatus, invalidAddress, true);
        latestCopy = target;
        shareUrl.value = target.href;
        shareResult.hidden = false;
        try {
            localStorage.setItem(shareAddressKey, target.origin);
        } catch {}
        feedback(shareStatus);
        let copied = false;
        try {
            await navigator.clipboard.writeText(target.href);
            copied = true;
        } catch {}
        if (latestCopy !== target || !shareDialog.open || shareResult.hidden) return;
        if (copied) feedback(shareStatus, "已复制邀请链接。");
        else {
            feedback(shareStatus, "请手动复制下方链接。");
            shareUrl.focus();
            shareUrl.select();
        }
    });
}
