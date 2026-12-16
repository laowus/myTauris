// 示例命令：Tauri 前端通过 invoke("greet") 调用，返回拼接后的问候语
// 参考文档：https://tauri.app/develop/calling-rust/


// Edge 在线语音（发给前端的音色数据结构）
// 这些字段用于界面下拉框展示，personalities 表示语音风格标签（如 cheerful、sad）
#[derive(serde::Serialize)]
struct EdgeVoice {
    name: String,           // 完整音色名，合成时传给服务端的 voice_name
    short_name: String,     // 简写名，如 zh-CN-XiaoxiaoNeural
    gender: String,         // 性别：Male / Female
    locale: String,         // 语言地区，如 zh-CN、en-US
    friendly_name: String,  // 友好展示名（含性别等描述）
    personalities: Vec<String>, // 语音风格标签集合
}

// 命令：拉取 Edge 全部可用音色（当前约 310 个）
#[tauri::command]
async fn edge_list_voices() -> Result<Vec<EdgeVoice>, String> {
    // get_voices_list 是同步阻塞网络请求，放进 spawn_blocking 避免阻塞异步运行时
    tauri::async_runtime::spawn_blocking(|| {
        let voices = msedge_tts::voice::get_voices_list().map_err(|e| e.to_string())?;
        Ok(voices
            .into_iter()
            .map(|v| EdgeVoice {
                name: v.name,
                // 源结构里以下字段都是 Option，缺失时用默认空串兜底
                short_name: v.short_name.unwrap_or_default(),
                gender: v.gender.unwrap_or_default(),
                locale: v.locale.unwrap_or_default(),
                friendly_name: v.friendly_name.unwrap_or_default(),
                // voice_tag 与 voice_personalities 都可能为 None，逐层解包
                personalities: v
                    .voice_tag
                    .and_then(|t| t.voice_personalities)
                    .unwrap_or_default(),
            })
            .collect())
    })
    .await
    .map_err(|e| e.to_string())?
}

// Edge 合成返回的音频数据（发给前端）
#[derive(serde::Serialize)]
struct EdgeAudio {
    mime: String,      // 音频类型，这里是 audio/mpeg
    audio: Vec<u8>,    // MP3 原始字节，前端转 Blob 后用 Audio 播放
}

// 命令：把文本合成为语音，返回 MP3 字节
// 注意 rate/pitch/volume 是 i32 百分比（0 为正常，+20 表示加快 20%），
// 不是浮点倍率；前端会先做 (倍率-1)*100 的换算再传入
#[tauri::command]
async fn edge_synthesize(
    text: String,
    voice: String,
    rate: i32,
    pitch: i32,
    volume: i32,
) -> Result<EdgeAudio, String> {
    // 空文本直接拒绝，避免发起无意义的网络请求
    if text.trim().is_empty() {
        return Err("EMPTY_TEXT".to_string());
    }
    // 同步 WebSocket 合成同样放进 spawn_blocking
    tauri::async_runtime::spawn_blocking(move || {
        use msedge_tts::tts::{client::connect, SpeechConfig};
        // audio_format 必须是服务端支持的编码，这里用 24kHz 48kbps MP3
        let config = SpeechConfig {
            voice_name: voice,
            audio_format: "audio-24khz-48kbitrate-mono-mp3".to_string(),
            pitch,
            rate,
            volume,
        };

        // connect 建立到微软 Edge 朗读服务的 WebSocket 连接
        let mut client = connect().map_err(|e| e.to_string())?;
        // 合成文本，内部会生成并校验 Sec-MS-GEC 签名令牌
        let audio = client.synthesize(&text, &config).map_err(|e| e.to_string())?;
        Ok(EdgeAudio {
            mime: "audio/mpeg".to_string(),
            audio: audio.audio_bytes,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

// 命令：读取随程序分发的默认文本文件（src-tauri/resources/default.txt）
// 开发态资源未打包，走 src-tauri/resources 相对路径；打包后走 resolve_resource
// 两者都失败时返回空串，由前端决定是否提示，避免启动即报错
#[tauri::command]
fn load_default_text(app: tauri::AppHandle) -> Result<String, String> {
    use tauri::Manager;
    let mut candidates: Vec<std::path::PathBuf> = Vec::new();
    // 打包态：资源被复制到程序资源目录，这里能得到准确位置
    if let Ok(p) = app.path().resolve("resources/default.txt", tauri::path::BaseDirectory::Resource) {
        candidates.push(p);
    }
    // 开发态：cargo 的工作目录是 src-tauri，直接拼相对路径即可
    candidates.push(std::path::PathBuf::from("resources/default.txt"));
    candidates.push(std::path::PathBuf::from("src-tauri/resources/default.txt"));
    for path in candidates {
        if path.is_file() {
            match std::fs::read_to_string(&path) {
                Ok(content) => return Ok(content),
                Err(e) => return Err(format!("读取失败 {}: {}", path.display(), e)),
            }
        }
    }
    Ok(String::new())
}
// 应用入口：注册插件与命令，然后启动 Tauri
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init()) // 打开链接/文件的插件
        .plugin(tauri_plugin_tts::init())    // 系统原生 TTS 插件
        .plugin(tauri_plugin_dialog::init()) // 文件打开/保存对话框
        .plugin(tauri_plugin_fs::init())     // 文件读写
        .invoke_handler(tauri::generate_handler![
            edge_list_voices,
            load_default_text,
            edge_synthesize
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
