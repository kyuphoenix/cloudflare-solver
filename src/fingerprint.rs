use crate::server::json;
use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug)]
pub struct Profile {
    pub name: String,
    pub model: String,
    pub width: u32,
    pub height: u32,
    pub device_pixel_ratio: f64,
    pub video_renderer: String,
    pub video_vendor: String,
    pub oscpu: String,
    pub platform: String,
    pub not_brand_name: String,
    pub not_brand_version: String,
}

// single source of truth so headers and JS never disagree
#[derive(Clone, Debug)]
pub struct ActiveProfile {
    pub profile: Profile,
    pub randomized: bool,
    pub chrome_major: u32,
    pub chrome_full: String,
    pub android_major: u32,
    pub platform_version: String,
    pub user_agent: String,
    pub sec_ch_ua: String,
    pub sec_ch_ua_full_version_list: String,
    /// true = 移动设备指纹（Android 竖屏）；false = 桌面指纹（Windows 横屏）。
    /// 注意：桩路径（假页面）配移动指纹时，真 sitekey 拿不到 token，桌面指纹能拿到，
    /// 所以这个开关是可测的、也被真实需要的。
    pub mobile: bool,
}

impl ActiveProfile {
    /// 日志用的一句话描述。必须和**实际生效**的指纹一致 ——
    /// 以前日志硬写 "Android {n}"，桌面档位下会打出 "Android 10"（其实是 Windows NT 10.0），
    /// 排查时严重误导。
    pub fn describe(&self) -> String {
        let kind = if self.mobile {
            format!("mobile, Android {}", self.android_major)
        } else {
            format!("desktop, Windows NT {}.0", self.android_major)
        };
        let mut out = format!(
            "{} ({}, Chrome {}",
            self.profile.name, kind, self.chrome_major
        );
        if self.randomized {
            out.push_str(", randomized");
        }
        out.push(')');
        out
    }
}

/// 设备指纹档位。唯一来源是 TURNSTILE_DEVICE_PROFILE，默认 desktop。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceProfileMode {
    /// Windows 桌面指纹（UA / sec-ch-ua ?0 / Win32 / 1920x1080 / 无触控）
    Desktop,
    /// Android 竖屏指纹（固定 Pixel 9 Pro 兜底档案）
    Mobile,
}

pub fn device_profile_mode() -> DeviceProfileMode {
    match std::env::var("TURNSTILE_DEVICE_PROFILE") {
        Ok(value) => match value.trim().to_ascii_lowercase().as_str() {
            "mobile" => DeviceProfileMode::Mobile,
            // 空值 / 无法识别的值一律按默认桌面处理，不静默切到别的档位
            _ => DeviceProfileMode::Desktop,
        },
        Err(_) => DeviceProfileMode::Desktop,
    }
}

/// browser_product 是 Chrome 自己报的 UA，用来让指纹里的版本号和真实二进制一致。
///
/// 以前这里有个 randomize 入参，桩模式恒传 true，于是无论
/// TURNSTILE_DEVICE_PROFILE 设成什么都没用 —— 每次都随机挑一台 Android 手机，
/// 日志打出 "Honor 90 (Chrome 140, Android 12)"，把「默认桌面」的配置彻底盖掉。
/// 现在档位只由 TURNSTILE_DEVICE_PROFILE 决定，日志也就不会说谎了。
pub fn applied_for_mode(browser_product: Option<&str>) -> Result<ActiveProfile, String> {
    let browser_chrome = browser_product.and_then(parse_chrome_version);
    let (chrome_major, chrome_full) =
        browser_chrome.unwrap_or_else(|| (148, "148.0.0.0".to_string()));

    match device_profile_mode() {
        DeviceProfileMode::Desktop => Ok(apply_profile(
            desktop_fingerprint_profile(),
            String::new(),
            false,
            &chrome_full,
            chrome_major,
            // Windows 10/11 都报 10.0，复用 android_major 这个位置作为 NT 版本号
            10,
            false,
        )),
        DeviceProfileMode::Mobile => {
            let profile = default_fingerprint_profile();
            // ua_model 必须跟 profile.model 一致，否则 UA 会变成 "Android 16; K"
            let ua_model = profile.model.clone();
            Ok(apply_profile(
                profile,
                ua_model,
                false,
                &chrome_full,
                chrome_major,
                16,
                true,
            ))
        }
    }
}

fn parse_chrome_version(product: &str) -> Option<(u32, String)> {
    let marker = product
        .find("Chrome/")
        .map(|index| index + "Chrome/".len())
        .or_else(|| {
            product
                .find("HeadlessChrome/")
                .map(|index| index + "HeadlessChrome/".len())
        })?;
    let version = product[marker..]
        .chars()
        .take_while(|ch| ch.is_ascii_digit() || *ch == '.')
        .collect::<String>();
    if version.is_empty() {
        return None;
    }
    let major = version.split('.').next()?.parse::<u32>().ok()?;
    Some((major, version))
}

fn apply_profile(
    profile: Profile,
    ua_model: String,
    randomized: bool,
    chrome_full: &str,
    chrome_major: u32,
    android_major: u32,
    mobile: bool,
) -> ActiveProfile {
    let (platform_version, user_agent) = if mobile {
        (
            format!("{}.0.0", android_major),
            format!(
                "Mozilla/5.0 (Linux; Android {}; {}) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{} Mobile Safari/537.36",
                android_major, ua_model, chrome_full
            ),
        )
    } else {
        (
            // Windows 10/11 都报 10.0.0
            format!("{}.0.0", android_major),
            format!(
                "Mozilla/5.0 (Windows NT {}.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{} Safari/537.36",
                android_major, chrome_full
            ),
        )
    };

    let sec_ch_ua = format!(
        "\"Chromium\";v=\"{}\", \"Google Chrome\";v=\"{}\", \"{}\";v=\"{}\"",
        chrome_major, chrome_major, profile.not_brand_name, profile.not_brand_version
    );
    // full-version-list carries the complete a.b.c.d, gated on random mode
    let sec_ch_ua_full_version_list = format!(
        "\"Chromium\";v=\"{}\", \"Google Chrome\";v=\"{}\", \"{}\";v=\"{}.0.0.0\"",
        chrome_full, chrome_full, profile.not_brand_name, profile.not_brand_version
    );

    ActiveProfile {
        profile,
        randomized,
        chrome_major,
        chrome_full: chrome_full.to_string(),
        android_major,
        platform_version,
        user_agent,
        sec_ch_ua,
        sec_ch_ua_full_version_list,
        mobile,
    }
}

fn default_fingerprint_profile() -> Profile {
    Profile {
        name: "Pixel 9 Pro".to_string(),
        model: "Pixel 9 Pro".to_string(),
        width: 412,
        height: 915,
        device_pixel_ratio: 2.625,
        video_renderer: "Adreno (TM) 740".to_string(),
        video_vendor: "Qualcomm".to_string(),
        oscpu: "Linux armv81".to_string(),
        platform: "Linux armv81".to_string(),
        not_brand_name: "Not(A:Brand".to_string(),
        not_brand_version: "99".to_string(),
    }
}

// 桌面 profile：桩路径（假页面）配移动指纹时，真 sitekey 拿不到 token
// （实测 bodyLen 停在 268 = 只有容器），换成桌面指纹就能拿到。
fn desktop_fingerprint_profile() -> Profile {
    Profile {
        name: "Windows Desktop".to_string(),
        model: "".to_string(),
        width: 1920,
        height: 1080,
        device_pixel_ratio: 1.0,
        video_renderer:
            "ANGLE (Intel, Intel(R) UHD Graphics 630 Direct3D11 vs_5_0 ps_5_0, D3D11)".to_string(),
        video_vendor: "Google Inc. (Intel)".to_string(),
        oscpu: "Windows NT 10.0; Win64; x64".to_string(),
        platform: "Win32".to_string(),
        not_brand_name: "Not(A:Brand".to_string(),
        not_brand_version: "99".to_string(),
    }
}
pub fn headers_json(applied: &ActiveProfile) -> String {
    let mut fields = vec![
        ("sec-ch-ua", json::string(&applied.sec_ch_ua)),
        (
            "sec-ch-ua-mobile",
            json::string(if applied.mobile { "?1" } else { "?0" }),
        ),
        (
            "sec-ch-ua-platform",
            json::string(if applied.mobile { "\"Android\"" } else { "\"Windows\"" }),
        ),
        ("user-agent", json::string(&applied.user_agent)),
        ("accept-language", json::string("en-US,en;q=0.9")),
    ];

    if applied.randomized {
        fields.extend([
            (
                "sec-ch-ua-platform-version",
                json::string(&format!("\"{}\"", applied.platform_version)),
            ),
            (
                "sec-ch-ua-model",
                json::string(&format!("\"{}\"", applied.profile.model)),
            ),
            (
                "sec-ch-ua-full-version",
                json::string(&format!("\"{}\"", applied.chrome_full)),
            ),
            (
                "sec-ch-ua-full-version-list",
                json::string(&applied.sec_ch_ua_full_version_list),
            ),
        ]);
    }

    json::object(&fields)
}

pub fn user_agent_override_json(applied: &ActiveProfile) -> String {
    json::object(&[
        ("userAgent", json::string(&applied.user_agent)),
        ("acceptLanguage", json::string("en-US,en;q=0.9")),
        ("platform", json::string(if applied.mobile { "Android" } else { "Win32" })),
        ("userAgentMetadata", user_agent_metadata_json(applied)),
    ])
}

fn user_agent_metadata_json(applied: &ActiveProfile) -> String {
    json::object(&[
        ("brands", brands_json(applied)),
        ("fullVersionList", full_version_list_json(applied)),
        ("fullVersion", json::string(&applied.chrome_full)),
        ("platform", json::string(if applied.mobile { "Android" } else { "Windows" })),
        ("platformVersion", json::string(&applied.platform_version)),
        ("architecture", json::string(if applied.mobile { "" } else { "x86" })),
        ("model", json::string(&applied.profile.model)),
        ("mobile", if applied.mobile { "true" } else { "false" }.to_string()),
        ("bitness", json::string(if applied.mobile { "" } else { "64" })),
        ("wow64", "false".to_string()),
    ])
}

fn brand_version_json(brand: &str, version: &str) -> String {
    json::object(&[
        ("brand", json::string(brand)),
        ("version", json::string(version)),
    ])
}

fn brands_json(applied: &ActiveProfile) -> String {
    format!(
        "[{},{},{}]",
        brand_version_json("Chromium", &applied.chrome_major.to_string()),
        brand_version_json("Google Chrome", &applied.chrome_major.to_string()),
        brand_version_json(
            &applied.profile.not_brand_name,
            &applied.profile.not_brand_version,
        )
    )
}

fn full_version_list_json(applied: &ActiveProfile) -> String {
    format!(
        "[{},{},{}]",
        brand_version_json("Chromium", &applied.chrome_full),
        brand_version_json("Google Chrome", &applied.chrome_full),
        brand_version_json(
            &applied.profile.not_brand_name,
            &format!("{}.0.0.0", applied.profile.not_brand_version),
        )
    )
}

fn navigator_user_agent_data_json(applied: &ActiveProfile) -> String {
    json::object(&[
        ("brands", brands_json(applied)),
        ("mobile", if applied.mobile { "true" } else { "false" }.to_string()),
        ("platform", json::string(if applied.mobile { "Android" } else { "Win32" })),
        ("platformVersion", json::string(&applied.platform_version)),
        ("architecture", json::string(if applied.mobile { "" } else { "x86" })),
        ("bitness", json::string(if applied.mobile { "" } else { "64" })),
        ("model", json::string(&applied.profile.model)),
        ("uaFullVersion", json::string(&applied.chrome_full)),
        ("fullVersion", json::string(&applied.chrome_full)),
        ("fullVersionList", full_version_list_json(applied)),
        ("wow64", "false".to_string()),
    ])
}

pub fn fingerprint_script(applied: &ActiveProfile) -> String {
    let history_len = 2 + pseudo_random_usize(4);
    // navigator.appVersion is the UA minus the leading "Mozilla/"
    let app_version = match applied.user_agent.strip_prefix("Mozilla/") {
        Some(rest) => rest.to_string(),
        None => applied.user_agent.clone(),
    };

    let js_template = include_str!("device.js");
    js_template
        .replace("__USER_AGENT__", &json::string(&applied.user_agent))
        .replace("__APP_VERSION__", &json::string(&app_version))
        .replace("__PLATFORM__", &json::string(&applied.profile.platform))
        .replace("__OSCPU__", &json::string(&applied.profile.oscpu))
        .replace("__USER_AGENT_DATA_METADATA__", &navigator_user_agent_data_json(applied))
        .replace("__WIDTH__", &applied.profile.width.to_string())
        .replace("__HEIGHT__", &applied.profile.height.to_string())
        .replace("__DPR__", &applied.profile.device_pixel_ratio.to_string())
        .replace("__HISTORY_LEN__", &history_len.to_string())
        .replace("__VIDEO_VENDOR__", &json::string(&applied.profile.video_vendor))
        .replace("__VIDEO_RENDERER__", &json::string(&applied.profile.video_renderer))
}

// per-thread PRNG (SplitMix64). seeded once per thread from the wall clock mixed
// with a global atomic bump, so two threads picking a profile at the same
// instant get different streams. advancing the state each call also
// decorrelates back-to-back picks within a solve.
thread_local! {
    static RNG_STATE: Cell<u64> = Cell::new(seed_rng_state());
}

// the atomic bump guarantees uniqueness even if two threads read the same nanos;
// mixing the clock keeps it unpredictable across restarts. never returns 0.
fn seed_rng_state() -> u64 {
    static COUNTER: AtomicU64 = AtomicU64::new(0x2545_F491_4F6C_DD1D);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos() as u64)
        .unwrap_or(0);
    let bump = COUNTER.fetch_add(0x9E37_79B9_7F4A_7C15, Ordering::Relaxed);
    let seed = nanos ^ bump.rotate_left(17);
    if seed == 0 {
        0x9E37_79B9_7F4A_7C15
    } else {
        seed
    }
}

fn next_rng_u64() -> u64 {
    RNG_STATE.with(|state| {
        let next = state.get().wrapping_add(0x9E37_79B9_7F4A_7C15);
        state.set(next);
        let mut z = next;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    })
}

// uniform-ish pick in [0, max); not crypto
fn pseudo_random_usize(max: usize) -> usize {
    if max <= 1 {
        return 0;
    }
    (next_rng_u64() % max as u64) as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHROME_UA: &str =
        "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/159.0.0.0 Safari/537.36";

    // 一个测试里顺序切档位，避免多测试并行改环境变量互相踩
    #[test]
    fn device_profile_follows_env() {
        std::env::set_var("TURNSTILE_DEVICE_PROFILE", "desktop");
        let desktop = applied_for_mode(Some(CHROME_UA)).unwrap();
        assert!(!desktop.mobile, "desktop 档位必须是桌面指纹");
        assert!(!desktop.randomized);
        assert!(desktop.user_agent.contains("Windows NT 10.0"));
        assert_eq!(desktop.profile.width, 1920);
        assert_eq!(desktop.chrome_major, 159, "版本号必须跟真实二进制一致");
        assert!(desktop.describe().contains("desktop, Windows NT 10.0"));

        std::env::set_var("TURNSTILE_DEVICE_PROFILE", "mobile");
        let mobile = applied_for_mode(Some(CHROME_UA)).unwrap();
        assert!(mobile.mobile, "mobile 档位必须是移动指纹");
        assert!(!mobile.randomized);
        assert!(mobile.user_agent.contains("Android 16"));
        // 曾经这里传的是占位符 "K"，UA 会变成 "Android 16; K)"
        assert!(mobile.user_agent.contains("Pixel 9 Pro"));
        assert!(!mobile.user_agent.contains("; K)"));

        // 无法识别的值必须落到默认桌面，不能静默退回随机
        std::env::set_var("TURNSTILE_DEVICE_PROFILE", "bogus");
        assert_eq!(device_profile_mode(), DeviceProfileMode::Desktop);

        std::env::remove_var("TURNSTILE_DEVICE_PROFILE");
        let default = applied_for_mode(Some(CHROME_UA)).unwrap();
        assert!(!default.mobile, "不设变量时默认必须是桌面");
    }
}
