/// App-wide HTTP client with Ronna user agent.
pub fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent("RonnaLightspeed/0.1 (+https://ronna-lightspeed.dev)")
        .build()
        .expect("failed to build HTTP client")
}
