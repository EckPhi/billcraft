; The installer for Windows. scripts/package-windows.ps1 builds it.
; It installs for one person, so it needs no administrator. The data folder is not part of it:
; updating and uninstalling keep the invoices.

[Setup]
AppId={{7B0E5C39-5D0C-4B1B-9C53-2F1D0B5E6A84}
AppName=BillCraft
AppVersion={#Version}
AppVerName=BillCraft {#Version}
AppPublisher=EckPhi
AppPublisherURL=https://github.com/EckPhi/billcraft
VersionInfoVersion={#FileVersion}
DefaultDirName={autopf}\BillCraft
PrivilegesRequired=lowest
DisableProgramGroupPage=yes
DisableDirPage=auto
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
; The oldest Windows that WebView2 supports.
MinVersion=10.0.17763
SetupIconFile={#Root}\assets\icons\BillCraft.ico
UninstallDisplayIcon={app}\billcraft.exe
UninstallDisplayName=BillCraft
WizardStyle=modern
Compression=lzma2
SolidCompression=yes
; Windows cannot replace a running program, so the installer offers to close BillCraft.
CloseApplications=yes
RestartApplications=no
SourceDir={#Staging}
OutputDir={#OutputDir}
OutputBaseFilename={#OutputName}

[Languages]
Name: "en"; MessagesFile: "compiler:Default.isl"
Name: "de"; MessagesFile: "compiler:Languages\German.isl"

[CustomMessages]
en.WebViewMissing=BillCraft needs Microsoft Edge WebView2, which is missing on this computer. Open the Microsoft download page?
de.WebViewMissing=BillCraft braucht Microsoft Edge WebView2. Es fehlt auf diesem Computer. Downloadseite von Microsoft öffnen?
en.CloseBillCraft=BillCraft is open. Close it, then choose Retry.
de.CloseBillCraft=BillCraft ist geöffnet. Bitte schließen und dann „Wiederholen“ wählen.

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; Flags: unchecked

[Files]
Source: "*"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\BillCraft"; Filename: "{app}\billcraft.exe"
Name: "{autodesktop}\BillCraft"; Filename: "{app}\billcraft.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\billcraft.exe"; Description: "{cm:LaunchProgram,BillCraft}"; Flags: nowait postinstall skipifsilent

[Code]
const
  WebViewKey = 'Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}';

function HasVersion(Root: Integer; Key: String): Boolean;
var
  Version: String;
begin
  Result := RegQueryStringValue(Root, Key, 'pv', Version) and (Version <> '') and (Version <> '0.0.0.0');
end;

function WebViewInstalled: Boolean;
begin
  Result := HasVersion(HKLM32, 'SOFTWARE\' + WebViewKey) or HasVersion(HKCU, 'Software\' + WebViewKey);
end;

{ Windows cannot remove a running program. }
function InitializeUninstall: Boolean;
begin
  Result := True;
  while Result and CheckForMutexes('BillCraftWindow') do
    Result := SuppressibleMsgBox(CustomMessage('CloseBillCraft'), mbError, MB_RETRYCANCEL, IDCANCEL) = IDRETRY;
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  Code: Integer;
begin
  if (CurStep = ssPostInstall) and not WebViewInstalled then
    if SuppressibleMsgBox(CustomMessage('WebViewMissing'), mbConfirmation, MB_YESNO, IDNO) = IDYES then
      ShellExec('open', 'https://go.microsoft.com/fwlink/p/?LinkId=2124703', '', '', SW_SHOWNORMAL, ewNoWait, Code);
end;
