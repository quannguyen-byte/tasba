# Turn on Google and Microsoft mail sign-in

For people who build Tasba themselves. Register only the service you need. Without this, mail still works with an app password.

## Microsoft

1. In [Microsoft Entra](https://entra.microsoft.com/), open **App registrations → New registration**. Allow any Entra ID tenant and personal Microsoft accounts. Leave the redirect URI empty.
2. Copy the **Application (client) ID**.
3. Under **Authentication**, add the **Mobile and desktop applications** platform with the redirect URI `http://localhost`. Do not create a client secret.
4. Under **API permissions**, add the delegated Microsoft Graph permissions `Mail.ReadBasic`, `User.Read` and `offline_access`.

## Google

1. In [Google Cloud](https://console.cloud.google.com/), create a project and enable the [Gmail API](https://console.cloud.google.com/apis/library/gmail.googleapis.com).
2. Set up **Google Auth Platform** with the **External** audience. Add your address under **Test users**, and add the scope `https://www.googleapis.com/auth/gmail.metadata` under **Data Access**.
3. Under **Clients**, create a **Desktop app** client. Copy its client ID and client secret.

Google treats this scope as restricted. While the app is in testing, access expires after 7 days and at most 100 test users can sign in. A public release needs [verification](https://support.google.com/cloud/answer/15549945).

## Give the IDs to Tasba

Add them to `%APPDATA%\Tasba\config.toml`. Keep any `accounts` line that is already there.

```toml
[mail]
microsoft_client_id = "…"
google_client_id = "…"
google_client_secret = "…"
```

To build them in instead, set `PILUNE_MICROSOFT_CLIENT_ID`, `PILUNE_GOOGLE_CLIENT_ID` and `PILUNE_GOOGLE_CLIENT_SECRET` before running Cargo. The file wins over the build, and an empty value turns a built-in ID off. Never put passwords or tokens in this file.
