// Stable online bootstrapper. The tagged offline package contains the version-specific installer.
using System;
using System.Diagnostics;
using System.Drawing;
using System.IO;
using System.Linq;
using System.Net;
using System.Runtime.Serialization;
using System.Runtime.Serialization.Json;
using System.Security.Cryptography;
using System.Threading.Tasks;
using System.Windows.Forms;

[DataContract]
sealed class Release {
    [DataMember] public string tag_name;
    [DataMember] public Asset[] assets;
}
[DataContract]
sealed class Asset {
    [DataMember] public string name;
    [DataMember] public string browser_download_url;
    [DataMember] public string digest;
    [DataMember] public long size;
}

sealed class Setup : Form {
    const string Repo = "glebbb5029/Glebus-AI-Agent";
    const string Package = "GlebusAI-Agent-Offline.exe";
    readonly Label status = new Label { Left=24, Top=66, Width=470, Height=58 };
    readonly ProgressBar progress = new ProgressBar { Left=24, Top=130, Width=462, Height=15 };
    readonly Button start = new Button { Text="Скачать и установить", Left=264, Top=170, Width=222, Height=38 };
    readonly Button cancel = new Button { Text="Отмена", Left=24, Top=170, Width=112, Height=38 };
    WebClient client;
    bool cancelling;

    Setup() {
        Text = "Установка Glebus AI-Agent";
        Font = new Font("Segoe UI", 10);
        ClientSize = new Size(510, 232);
        StartPosition = FormStartPosition.CenterScreen;
        FormBorderStyle = FormBorderStyle.FixedDialog;
        MaximizeBox = false;
        AutoScaleMode = AutoScaleMode.Dpi;
        Icon = Icon.ExtractAssociatedIcon(Application.ExecutablePath);
        Controls.AddRange(new Control[] { new Label { Text="Glebus AI-Agent", Font=new Font(Font, FontStyle.Bold), Top=22, Left=24, Height=32, Width=460 }, status, progress, start, cancel });
        status.Text = "Последняя стабильная версия с GitHub\nПапка установки: C:\\Glebus\\AI-Agent";
        AcceptButton = start;
        CancelButton = cancel;
        start.Click += async (s,e) => await Download();
        cancel.Click += (s,e) => Close();
        FormClosing += (s,e) => {
            if (client != null) { e.Cancel = true; cancelling = true; client.CancelAsync(); }
        };
    }

    internal static Asset GetPackage(Release release) {
        var asset = release.assets.SingleOrDefault(a => a.name == Package);
        var expected = "https://github.com/" + Repo + "/releases/download/" + release.tag_name + "/" + Package;
        if (asset == null || asset.size < 1 || asset.browser_download_url != expected ||
            String.IsNullOrEmpty(asset.digest) || !asset.digest.StartsWith("sha256:") || asset.digest.Length != 71)
            throw new InvalidDataException("Пакет обновления пока недоступен. Повторите попытку позже.");
        return asset;
    }

    internal static void Verify(Asset asset, Stream file) {
        using (var sha = SHA256.Create()) {
            string digest = "sha256:" + BitConverter.ToString(sha.ComputeHash(file)).Replace("-", "");
            if (file.Length != asset.size || !String.Equals(asset.digest, digest, StringComparison.OrdinalIgnoreCase))
                throw new InvalidDataException("Не удалось подтвердить целостность файла. Установка отменена.");
        }
    }

    async Task Download() {
        start.Enabled = false;
        progress.Value = 0;
        string dir = Path.Combine(Path.GetTempPath(), "Glebus-" + Guid.NewGuid().ToString("N"));
        string path = Path.Combine(dir, Package);
        bool launched = false;
        try {
            status.Text = "Проверяем последнюю версию на GitHub…";
            Directory.CreateDirectory(dir);
            using (client = new WebClient()) {
                client.Headers[HttpRequestHeader.UserAgent] = "GlebusSetup/1.0";
                var json = await client.DownloadDataTaskAsync("https://api.github.com/repos/" + Repo + "/releases/latest");
                if (cancelling) return;
                var release = (Release)new DataContractJsonSerializer(typeof(Release)).ReadObject(new MemoryStream(json));
                var asset = GetPackage(release);
                status.Text = "Скачиваем Glebus AI-Agent " + release.tag_name + "…";
                client.DownloadProgressChanged += (s,e) => progress.Value = Math.Max(0, Math.Min(100, e.ProgressPercentage));
                await client.DownloadFileTaskAsync(new Uri(asset.browser_download_url), path);
                if (cancelling) return;
                status.Text = "Проверяем целостность файла…";
                using (var file = File.OpenRead(path)) {
                    Verify(asset, file);
                    using (var wizard = Process.Start(new ProcessStartInfo(path) { UseShellExecute=false, WorkingDirectory=dir })) {
                        launched = true;
                        Hide();
                        await Task.Run(() => wizard.WaitForExit());
                    }
                }
            }
        } catch (Exception ex) {
            if (!cancelling) {
                status.Text = "Установка не завершена.";
                MessageBox.Show(this, ex.Message, Text, MessageBoxButtons.OK, MessageBoxIcon.Warning);
            }
        } finally {
            client = null;
            try { File.Delete(path); Directory.Delete(dir); } catch (IOException) {} catch (UnauthorizedAccessException) {}
            if (launched || cancelling) Close();
            else { start.Enabled = true; start.Text = "Повторить"; }
        }
    }

    [STAThread] static void Main() {
        ServicePointManager.SecurityProtocol = SecurityProtocolType.Tls12;
        Application.EnableVisualStyles();
        Application.Run(new Setup());
    }
}
