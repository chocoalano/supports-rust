; Installer Windows. Dipanggil oleh `scripts/package.py installer`, yang mengisi /D di bawah:
; Version, Stage (isi folder program), VcRedist, OutDir, OutName.
; Daftar model yang diunduh dibuat oleh package.py ke folder generated\ (URL, ukuran, dan SHA-256
; dari deps/assets.lock.json); jangan menjalankan iscc tanpa itu.
; Pemasangan tanpa layar (/VERYSILENT) ikut mengunduh. Hanya /SKIPMODELS=1 yang
; melewatinya, untuk mesin tanpa internet dan untuk CI.

#include "generated\models-define.inc"

[Setup]
AppId={{8B7C2F0E-6D3A-4E0B-9C1A-5A2E9F4C7D11}
AppName=ESAS Supports
AppVersion={#Version}
AppPublisher=ESAS
DefaultDirName={autopf}\ESAS Supports
DisableProgramGroupPage=yes
PrivilegesRequired=admin
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir={#OutDir}
OutputBaseFilename={#OutName}
; Bobot model hampir tidak bisa dimampatkan lagi.
Compression=lzma2/fast
WizardStyle=modern
UninstallDisplayIcon={app}\esas-panel.exe
; Model yang diunduh (model bahasa dan wajah) menempati ruang tambahan; unduhannya juga singgah
; di folder sementara sebelum disalin.
ExtraDiskSpaceRequired={#ModelBytes}

[Tasks]
Name: desktopicon; Description: "Buat ikon di Desktop"

[Files]
Source: "{#Stage}\*"; DestDir: "{app}"; Flags: recursesubdirs ignoreversion
Source: "{#VcRedist}"; DestDir: "{tmp}"; DestName: "vc_redist.x64.exe"; Flags: deleteafterinstall
; Model yang diunduh wizard ke folder sementara (lihat NextButtonClick); disalin ke folder program.
#include "generated\models-files.inc"

[Icons]
Name: "{autoprograms}\ESAS Supports"; Filename: "{app}\esas-panel.exe"
Name: "{autodesktop}\ESAS Supports"; Filename: "{app}\esas-panel.exe"; Tasks: desktopicon

[Run]
Filename: "{tmp}\vc_redist.x64.exe"; Parameters: "/install /quiet /norestart"; StatusMsg: "Memasang Microsoft Visual C++..."
Filename: "{app}\esas-panel.exe"; Parameters: "init"; StatusMsg: "Mendaftarkan layanan..."; Flags: runhidden
; `init` juga mendaftarkan pemulihan otomatis (restart bila layanan mati) dan aturan firewall
; untuk komputer lain di jaringan privat pada semua profil jaringan.
; Pernyataan lisensi model wajah, hanya bila pengguna mencentangnya di wizard (atau /FACEACK=1).
; Layanan baru mau memakai model wajah setelah pernyataan ini tercatat di esas.env.
Filename: "{app}\esas-supports.exe"; Parameters: "--config ""{app}\esas.env"" face accept"; Check: FaceAckChosen; Flags: runhidden; StatusMsg: "Mencatat pernyataan lisensi model wajah..."
; shellexec: jendela kontrol meminta hak administrator.
Filename: "{app}\esas-panel.exe"; Description: "Buka ESAS Supports (tekan Start untuk menyalakan layanan)"; Flags: postinstall nowait skipifsilent shellexec

[UninstallRun]
; `net stop` menunggu sampai benar-benar berhenti, sehingga berkasnya bisa dihapus.
Filename: "{sys}\net.exe"; Parameters: "stop ESASSupports /y"; Flags: runhidden; RunOnceId: "HentikanLayanan"
Filename: "{sys}\sc.exe"; Parameters: "delete ESASSupports"; Flags: runhidden; RunOnceId: "HapusLayanan"
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall delete rule name=""ESAS Supports"""; Flags: runhidden; RunOnceId: "HapusFirewall"

[UninstallDelete]
Type: files; Name: "{app}\esas.env"
; Model yang diunduh tidak tercatat di daftar berkas installer.
Type: filesandordirs; Name: "{app}\models"

[Code]
var
  WasRunning: Boolean;
  ModelPage: TDownloadWizardPage;
  FacePage: TInputOptionWizardPage;

function SkipModels: Boolean;
begin
  Result := ExpandConstant('{param:SKIPMODELS|0}') = '1';
end;

// Ukuran dan SHA-256 harus cocok; berkas yang sudah sah (pembaruan) tidak diunduh lagi.
function ModelValid(const Path, Sha256: String): Boolean;
begin
  Result := FileExists(Path) and (CompareText(GetSHA256OfFile(Path), Sha256) = 0);
end;

#include "generated\models-code.inc"

function OnModelProgress(const Url, FileName: String; const Progress, ProgressMax: Int64): Boolean;
begin
  if (ProgressMax > 0) and (Progress = ProgressMax) then
    Log('Selesai diunduh: ' + FileName);
  Result := True;
end;

procedure InitializeWizard;
var
  Intro: String;
begin
  // Satu kalimat per baris: awal baris tidak boleh '#' (ISPP membacanya sebagai perintah).
  Intro := 'Verifikasi wajah memakai model YuNet dan SFace. Lisensinya terbuka, tetapi syarat penggunaan data yang dipakai untuk melatihnya belum terverifikasi untuk pemakaian komersial.';
  Intro := Intro + ' Layanan baru mau memakainya setelah Anda menyatakan sudah menimbang risiko ini.';
  Intro := Intro + ' Pernyataan dicatat di esas.env (FSA_FACE_MODEL_LICENSE_ACK) dan bisa dicabut dengan menghapus baris itu.';
  Intro := Intro + ' Tanpa dicentang, semua fitur lain tetap berjalan dan pernyataan bisa dicatat nanti dari tab Wajah di jendela kontrol.';
  FacePage := CreateInputOptionPage(wpSelectDir, 'Verifikasi wajah', 'Pernyataan lisensi model wajah', Intro, False, False);
  FacePage.Add('Saya sudah menimbang risiko ini untuk organisasi saya dan menerimanya');
  ModelPage := CreateDownloadPage('Mengunduh model',
    'Model bahasa dan model wajah diunduh lalu diperiksa SHA-256-nya. Ini bisa beberapa menit; jangan tutup jendela ini.',
    @OnModelProgress);
end;

function FaceAckChosen: Boolean;
begin
  Result := (ExpandConstant('{param:FACEACK|0}') = '1') or (not WizardSilent and FacePage.Values[0]);
end;

// Pembaruan: bila pernyataan sudah tercatat, tidak ditanyakan lagi.
function ShouldSkipPage(PageID: Integer): Boolean;
var
  Config: AnsiString;
begin
  Result := False;
  if (PageID = FacePage.ID) and LoadStringFromFile(WizardDirValue + '\esas.env', Config) then
    Result := Pos('FSA_FACE_MODEL_LICENSE_ACK={#FaceAck}', String(Config)) > 0;
end;

// Wizard tidak bisa lanjut memasang sebelum semua model terunduh dan sah. Gagal (internet putus,
// berkas rusak) menahan pengguna di halaman ini: periksa koneksi lalu tekan Install lagi.
function NextButtonClick(CurPageID: Integer): Boolean;
var
  Advice: String;
begin
  Result := True;
  if (CurPageID <> wpReady) or SkipModels then
    Exit;
  ModelPage.Clear;
  if AddModelDownloads(ModelPage) = 0 then
    Exit;
  ModelPage.Show;
  try
    try
      ModelPage.Download;
    except
      Result := False;
      if ModelPage.AbortedByUser then
        Log('Unduhan model dibatalkan pengguna.')
      else
      begin
        // Awal baris tidak boleh '#': ISPP membacanya sebagai perintah.
        Advice := 'Aplikasi baru dipasang setelah semua model lengkap. Periksa koneksi internet, lalu tekan Install lagi.';
        SuppressibleMsgBox('Model gagal diunduh:' + #13#10#13#10 + GetExceptionMessage + #13#10#13#10 + Advice,
          mbCriticalError, MB_OK, IDOK);
      end;
    end;
  finally
    ModelPage.Hide;
  end;
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Code: Integer;
begin
  Result := '';
  // Tanpa layar tidak ada halaman unduhan; gagal di sini membatalkan pemasangan (kode keluar 8).
  if WizardSilent and not SkipModels then
  begin
    try
      DownloadModelsSilently;
    except
      Result := 'Model gagal diunduh: ' + GetExceptionMessage;
      Exit;
    end;
  end;
  // Pembaruan: layanan lama harus berhenti sebelum berkasnya ditimpa.
  Exec(ExpandConstant('{sys}\net.exe'), 'stop ESASSupports /y', '', SW_HIDE, ewWaitUntilTerminated, Code);
  WasRunning := Code = 0;
  Result := '';
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  Code: Integer;
begin
  // Hanya mengembalikan keadaan semula; pemasangan baru tidak menyalakan apa pun.
  if (CurStep = ssPostInstall) and WasRunning then
    Exec(ExpandConstant('{sys}\sc.exe'), 'start ESASSupports', '', SW_HIDE, ewWaitUntilTerminated, Code);
end;
