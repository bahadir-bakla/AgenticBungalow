<h1 align="center">🌴 AgenticBungalow</h1>

<p align="center">
  <strong>Autonomous AI Operations Engine for Bungalow & Boutique Hotel Management</strong><br>
  <em>Built with Rust 🦀 — 100% Zero-Dependency, Ultra-Fast (<10ms Startup)</em>
</p>

<p align="center">
  <img src="https://img.shields.io/badge/Language-Rust-orange.svg" alt="Built with Rust">
  <img src="https://img.shields.io/badge/API-WhatsApp%20%7C%20Instagram-blue.svg">
  <img src="https://img.shields.io/badge/Architecture-Agentic%20Workflow-success.svg">
</p>

## 🚀 Overview

**AgenticBungalow** is a production-grade, AI-driven backend designed to completely automate customer support, reservation management, and business operations for bungalow rental companies. 

Unlike simple "Q&A" chatbots, AgenticBungalow uses **Agentic Workflows** to perform Triaging, Intent Classification, Excel/CSV Envrionment checks, and graceful Human-Handoffs. It seamlessly connects to WhatsApp Business and Instagram Graph APIs, featuring a built-in zero-dependency Web Dashboard.

## ✨ Key Features

### 🧠 1. Agentic Message Triage & Routing
- Automatically classifies incoming Turkish (or multi-language) messages into precise intents: `reservation_inquiry`, `payment_or_confirmation`, `cancellation_request`, `general_question`.
- SLA-based priority assigning: A user asking to cancel their reservation or make a payment is instantly flagged as **HIGH priority** and handed off to a human operator.

### 💬 2. Omni-Channel Media RAG (Bi-Directional)
- **Inbound:** When a customer sends a **Payment Receipt** (image/document), the bot doesn't crash or ignore it; it flags it as `[MEDYA ALINDI]` and alerts the dashboard.
- **Outbound:** AI agents can fetch Bungalow interior videos/photos dynamically and securely push them to the customer via official Meta Graph API payloads.

### 📊 3. Zero-Dependency Glassmorphism Dashboard
- Features a built-in, lightning-fast Web Dashboard served directly from the Rust binary (no Node.js/Next.js overhead).
- **Auto-Refreshing Timeline:** Operators can monitor live WhatsApp chat texts, bot responses, and system SLA delays in real time.
- **Color-Coded Alerts:** Payment requests (💸) and Operator Handoff calls (📞) are visibly badged.

### 🗂️ 4. Live Excel / CSV Inventory Integration
- Directly mounts and reads legacy Excel/CSV inventory files used by the business.
- Instantly answers customer questions like *"Is the Premium Bungalow available between 15-20 October?"* by querying the live CSV without human intervention.
- Features a searchable Data-Grid on the operator panel.

---

## 🛠️ Technology Stack

- **Backend Logic:** Rust (`tokio`, `axum`) — ensuring memory safety, concurrency, and <5MB RAM footprint.
- **AI Integration:** Agnostic OpenAI-compatible Provider Trait (supports Anthropic, OpenAI, local Ollama).
- **Database / CRM:** Custom fast-retrieval SQLite CRM module caching conversations and metadata.
- **Frontend Panel:** Hand-crafted Vanilla HTML/CSS/JS (Glassmorphism UI) served via Axum HTML routes.

---

## 🖥️ Setup & Installation

### Prerequisites
- [Rust](https://rustup.rs/) (stable toolchain)
- Meta Developer Account (for WhatsApp/Instagram API keys)

### 1. Clone and Build
```bash
git clone https://github.com/YOUR_USERNAME/AgenticBungalow.git
cd AgenticBungalow
cargo build --release
```

### 2. Configuration (`config.toml`)
The system expects a `config.toml` in the workspace directory containing your LLM provider and Meta credentials:

```toml
[channels_config.whatsapp]
access_token = "EAAB..."
phone_number_id = "123456789"
verify_token = "my-secret"

[channels_config.instagram]
access_token = "EAAB..."
page_id = "987654321"
verify_token = "my-secret"
```

### 3. Run the Operations Gateway
```bash
cargo run --release -- gateway --port 8080
```
- Web Dashboard will now be live at: `http://127.0.0.1:8080/dashboard`
- The WhatsApp Webhook listens at: `http://127.0.0.1:8080/whatsapp`

### 4. Public Tunnel (Optional)
To test Meta webhooks locally, expose the port using `ngrok` or `tailscale`:
```bash
ngrok http 8080
# Copy the HTTPS URL and paste it into the Meta Webhook Dashboard
```

---

## 🤝 Architecture Map

```mermaid
graph TD;
    A[WhatsApp / Instagram] -->|Webhook| B(Rust Axum Gateway);
    B --> C{Triage Agent};
    C -->|Intent: Payment| D[Human Handoff Queue];
    C -->|Intent: Reservation| E[Excel/CSV Inventory Agent];
    E --> F[Draft LLM Response];
    F -->|SendMessage Trait| A;
    B --> G[(SQLite CRM / Analytics)];
    G --> H[Web Operations Dashboard];
```

## 🙏 Acknowledgments & Attribution
This project processes its core agentic workflows and memory architecture using the blazing-fast [ZeroClaw](https://github.com/zeroclaw-labs/zeroclaw) open-source engine. 
- Special thanks to **Argenis**, the **Harvard**, **MIT**, and **Sundai.Club** communities for building the foundational `<5MB` RAM Rust backend that made this intensive multi-agent Bungalow Operations orchestration possible on low-cost hardware.

## 📜 License
This project is open-source and available under the MIT License. Built as a portfolio demonstration of Agentic Automation in high-throughput business scenarios.
