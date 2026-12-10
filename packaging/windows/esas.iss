; Installer Windows. Dipanggil oleh `scripts/package.py installer`, yang mengisi /D di bawah:
; Version, Stage (isi folder program), VcRedist, OutDir, OutName.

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

[Tasks]
Name: desktopicon; Description: "Buat ikon di Desktop"

[Files]
Source: "{#Stage}\*"; DestDir: "{app}"; Flags: recursesubdirs ignoreversion
Source: "{#VcRedist}"; DestDir: "{tmp}"; DestName: "vc_redist.x64.exe"; Flags: deleteafterinstall

[Icons]
Name: "{autoprograms}\ESAS Supports"; Filename: "{app}\esas-panel.exe"
Name: "{autodesktop}\ESAS Supports"; Filename: "{app}\esas-panel.exe"; Tasks: desktopicon

[Run]
Filename: "{tmp}\vc_redist.x64.exe"; Parameters: "/install /quiet /norestart"; StatusMsg: "Memasang Microsoft Visual C++..."
Filename: "{app}\esas-panel.exe"; Parameters: "init"; StatusMsg: "Mendaftarkan layanan..."; Flags: runhidden
; Komputer lain boleh menghubungi layanan, hanya di jaringan Private atau Domain. Aturannya
; dihapus dulu supaya pembaruan tidak menggandakannya.
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall delete rule name=""ESAS Supports"""; Flags: runhidden
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall add rule name=""ESAS Supports"" dir=in action=allow protocol=TCP profile=private,domain program=""{app}\esas-supports.exe"""; StatusMsg: "Membuka firewall..."; Flags: runhidden
; shellexec: jendela kontrol meminta hak administrator.
Filename: "{app}\esas-panel.exe"; Description: "Buka ESAS Supports (tekan Start untuk menyalakan layanan)"; Flags: postinstall nowait skipifsilent shellexec

[UninstallRun]
; `net stop` menunggu sampai benar-benar berhenti, sehingga berkasnya bisa dihapus.
Filename: "{sys}\net.exe"; Parameters: "stop ESASSupports /y"; Flags: runhidden; RunOnceId: "HentikanLayanan"
Filename: "{sys}\sc.exe"; Parameters: "delete ESASSupports"; Flags: runhidden; RunOnceId: "HapusLayanan"
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall delete rule name=""ESAS Supports"""; Flags: runhidden; RunOnceId: "HapusFirewall"

[UninstallDelete]
Type: files; Name: "{app}\esas.env"

[Code]
var
  WasRunning: Boolean;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Code: Integer;
begin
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
