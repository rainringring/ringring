import { createChat } from "/assets/chat.js";
import { initServerLinks } from "/assets/server-links.js";

const byId = (id) => document.getElementById(id);
const authForm = byId("auth-form");
const chat = createChat(request, () => leaveAccount("登录已过期，请重新登录。", true));
let registering = false;
let authBusy = false;
let accountId;

try { sessionStorage.removeItem("rust-web-session"); } catch {}

async function request(path, method = "GET", body, { signal, stream = false } = {}) {
    const headers = { Accept: stream ? "text/event-stream" : "application/json" };
    if (accountId !== undefined) headers["X-Rust-Chat-Account"] = accountId;
    if (body !== undefined) headers["Content-Type"] = "application/json";
    const response = await fetch(path, {
        method,
        headers,
        signal,
        body: body === undefined ? undefined : JSON.stringify(body),
    });
    if (!response.ok) {
        const error = new Error(`HTTP ${response.status}`);
        error.status = response.status;
        throw error;
    }
    if (stream) {
        if (!response.headers.get("content-type")?.startsWith("text/event-stream") || !response.body) {
            throw new Error("Expected an event stream");
        }
        return response.body;
    }
    return response.status === 204 ? undefined : response.json();
}

function errorMessage(error) {
    switch (error.status) {
        case 401: return "用户名或密码不正确。";
        case 403: return "请从聊天网站重新打开登录页，公网访问请使用 HTTPS。";
        case 409: return "该用户名已被使用。";
        case 429: return "尝试次数过多，请稍后再试。";
        case 400:
        case 413:
        case 422: return "请检查填写的内容。";
        case 503: return "服务暂时不可用，请稍后再试。";
        default: return error instanceof TypeError ? "无法连接服务，请检查网络后重试。" : "操作失败，请稍后再试。";
    }
}

function notice(message = "", isError = false) {
    const element = byId("auth-notice");
    element.textContent = message;
    element.dataset.error = String(isError);
}

function setAuthMode(nextMode) {
    registering = nextMode;
    const label = registering ? "注册" : "登录";
    byId("auth-heading").textContent = label;
    byId("auth-submit").textContent = label;
    byId("switch-label").textContent = registering ? "已有账号？" : "还没有账号？";
    byId("switch-auth").textContent = registering ? "登录" : "注册";
    byId("display-name-field").hidden = !registering;
    byId("password-hint").hidden = !registering;
    byId("password").autocomplete = registering ? "new-password" : "current-password";
    byId("password").value = "";
    notice();
}

function setAuthBusy(busy) {
    authBusy = busy;
    for (const control of authForm.elements) control.disabled = busy;
    byId("switch-auth").disabled = busy;
}

function leaveAccount(message, isError = false) {
    accountId = undefined;
    chat.stop();
    byId("account").hidden = true;
    byId("account-name").textContent = "";
    byId("auth-view").hidden = false;
    setAuthMode(false);
    notice(message, isError);
    byId("username").focus();
}

async function enterAccount(focusHeading = false) {
    const profile = await request("/api/auth/me");
    accountId = profile.id;
    byId("account-name").textContent = `${profile.display_name} · #${profile.id}`;
    byId("account").hidden = false;
    byId("auth-view").hidden = true;
    chat.start(profile, focusHeading);
}

byId("switch-auth").addEventListener("click", () => {
    setAuthMode(!registering);
    byId("username").focus();
});

authForm.addEventListener("submit", async (event) => {
    event.preventDefault();
    if (authBusy) return;

    const username = byId("username").value.trim();
    const password = byId("password").value;
    const displayName = byId("display-name").value.trim();
    if (registering && !/^[A-Za-z0-9_-]{3,32}$/.test(username)) {
        notice("用户名须为 3–32 个字母、数字、下划线或连字符。", true);
        byId("username").focus();
        return;
    }
    const passwordLength = [...password].length;
    if (registering && (passwordLength < 8 || passwordLength > 25)) {
        notice("密码须为 8–25 个字符。", true);
        byId("password").focus();
        return;
    }
    if (registering && [...displayName].length > 40) {
        notice("昵称最多 40 个字符。", true);
        byId("display-name").focus();
        return;
    }

    setAuthBusy(true);
    notice();
    try {
        if (registering) {
            await request("/api/auth/register", "POST", { username, password, display_name: displayName });
            byId("display-name").value = "";
            setAuthMode(false);
            notice("注册成功，请登录。");
        } else {
            await request("/api/auth/browser/login", "POST", { username, password });
            byId("password").value = "";
            await enterAccount(true);
        }
    } catch (error) {
        notice(errorMessage(error), true);
    } finally {
        setAuthBusy(false);
        if (!byId("auth-view").hidden) byId("password").focus();
    }
});

byId("logout").addEventListener("click", async (event) => {
    const button = event.currentTarget;
    button.disabled = true;
    try {
        await request("/api/auth/logout", "POST");
        leaveAccount("已退出登录。");
    } catch (error) {
        if (error.status === 401) leaveAccount("登录已过期，请重新登录。", true);
        else {
            const feedback = byId("chat-notice");
            feedback.textContent = "退出失败，请稍后重试。";
            feedback.dataset.error = "true";
        }
    } finally {
        button.disabled = false;
    }
});

async function restoreSession() {
    setAuthBusy(true);
    try {
        await enterAccount();
    } catch (error) {
        if (error.status !== 401) notice(errorMessage(error), true);
    } finally {
        setAuthBusy(false);
    }
}

initServerLinks();
restoreSession();
