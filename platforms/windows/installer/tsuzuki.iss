#ifndef AppVersion
  #error AppVersion is required
#endif
#ifdef Signing
  ; Sign tsuzuki.exe in place before it is stored, so the installed and standalone copies match.
  #define BinaryFlags "ignoreversion sign"
#else
  #define BinaryFlags "ignoreversion"
#endif

[Setup]
AppId={{3D20C3A1-BF57-43BF-B12B-93C300E4B327}
AppName=Tsuzuki
AppVersion={#AppVersion}
AppPublisher=Tsuzuki
AppPublisherURL=https://tsuzuki-app.github.io/
DefaultDirName={localappdata}\Programs\Tsuzuki
DisableDirPage=no
UsePreviousAppDir=yes
DisableProgramGroupPage=yes
DisableWelcomePage=yes
DisableReadyPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64os
ArchitecturesInstallIn64BitMode=x64os
MinVersion=10.0
WizardStyle=modern
WizardSizePercent=110,125
OutputDir={#OutputDir}
OutputBaseFilename=Tsuzuki-Setup-{#AppVersion}-x64
VersionInfoVersion={#AppVersion}
AllowCancelDuringInstall=no
CloseApplications=no
RestartApplications=no
SetupMutex=Local\Tsuzuki.Setup
UninstallDisplayIcon={app}\tsuzuki.exe
#ifdef Signing
SignTool=Tsuzuki
SignedUninstaller=yes
#endif

[Languages]
Name: "en"; MessagesFile: "compiler:Default.isl"
Name: "ja"; MessagesFile: "compiler:Languages\Japanese.isl"
Name: "zhHans"; MessagesFile: "compiler:Languages\ChineseSimplified.isl"
Name: "zhHant"; MessagesFile: "compiler:Languages\ChineseTraditional.isl"
Name: "ko"; MessagesFile: "compiler:Languages\Korean.isl"
Name: "es"; MessagesFile: "compiler:Languages\Spanish.isl"
Name: "fr"; MessagesFile: "compiler:Languages\French.isl"
Name: "de"; MessagesFile: "compiler:Languages\German.isl"

[CustomMessages]
en.Launch=Launch Tsuzuki
en.RuntimeError=Microsoft Edge WebView2 Runtime could not be installed. Check your internet connection and run setup again.
en.Running=Exit Tsuzuki from the notification area, then try again.
en.Downgrade=A newer version of Tsuzuki is already installed.
en.BackupError=Setup could not back up the previous Tsuzuki executable.
en.Elevated=Open Setup normally from your Windows account.

ja.Launch=Tsuzukiを起動
ja.RuntimeError=WebView2 Runtimeをインストールできませんでした。インターネット接続を確認し、セットアップをやり直してください。
ja.Running=通知領域のアイコンからTsuzukiを終了し、もう一度お試しください。
ja.Downgrade=新しいバージョンのTsuzukiが既にインストールされています。
ja.BackupError=以前のTsuzuki実行ファイルをバックアップできませんでした。
ja.Elevated=お使いのWindowsアカウントでセットアップを通常どおり開いてください。

fr.Launch=Lancer Tsuzuki
fr.RuntimeError=Impossible d’installer WebView2. Vérifiez la connexion Internet et réessayez.
fr.Running=Quittez Tsuzuki depuis la zone de notification, puis réessayez.
fr.Downgrade=Une version plus récente de Tsuzuki est déjà installée.
fr.BackupError=Impossible de sauvegarder le fichier exécutable précédent.
fr.Elevated=Ouvrez le programme d’installation normalement depuis votre compte Windows.

de.Launch=Tsuzuki starten
de.RuntimeError=WebView2 konnte nicht installiert werden. Prüfen Sie die Internetverbindung und versuchen Sie es erneut.
de.Running=Beenden Sie Tsuzuki im Infobereich und versuchen Sie es erneut.
de.Downgrade=Eine neuere Version von Tsuzuki ist bereits installiert.
de.BackupError=Die bisherige Programmdatei konnte nicht gesichert werden.
de.Elevated=Öffnen Sie Setup wie gewohnt mit Ihrem Windows-Konto.

es.Launch=Abrir Tsuzuki
es.RuntimeError=No se pudo instalar WebView2. Comprueba la conexión a Internet y vuelve a intentarlo.
es.Running=Cierra Tsuzuki desde el área de notificación y vuelve a intentarlo.
es.Downgrade=Ya hay una versión más reciente de Tsuzuki.
es.BackupError=No se pudo hacer una copia del ejecutable anterior.
es.Elevated=Abre el instalador normalmente desde tu cuenta de Windows.

ko.Launch=Tsuzuki 실행
ko.RuntimeError=WebView2를 설치하지 못했습니다. 인터넷 연결을 확인한 후 다시 시도하세요.
ko.Running=알림 영역에서 Tsuzuki를 종료한 후 다시 시도하세요.
ko.Downgrade=이미 더 최신 버전의 Tsuzuki가 설치되어 있습니다.
ko.BackupError=기존 프로그램 파일을 백업하지 못했습니다.
ko.Elevated=Windows 계정에서 설치 프로그램을 일반 실행하세요.

zhHans.Launch=启动 Tsuzuki
zhHans.RuntimeError=无法安装 WebView2。请检查网络连接后重试。
zhHans.Running=请从通知区域退出 Tsuzuki，然后重试。
zhHans.Downgrade=此设备已安装更新版本的 Tsuzuki。
zhHans.BackupError=无法备份原来的程序文件。
zhHans.Elevated=请从你的 Windows 帐户正常打开安装程序。

zhHant.Launch=啟動 Tsuzuki
zhHant.RuntimeError=無法安裝 WebView2。請檢查網路連線後再試一次。
zhHant.Running=請從通知區域結束 Tsuzuki，然後再試一次。
zhHant.Downgrade=這部裝置已安裝較新的 Tsuzuki。
zhHant.BackupError=無法備份原有的程式檔案。
zhHant.Elevated=請從你的 Windows 帳戶正常開啟安裝程式。

[Files]
Source: "{#BinaryDir}\tsuzuki.exe"; DestDir: "{app}"; Flags: {#BinaryFlags}
Source: "{#WebViewBootstrapper}"; DestName: "webview2-bootstrapper.exe"; Flags: dontcopy

[Icons]
Name: "{userprograms}\Tsuzuki"; Filename: "{app}\tsuzuki.exe"; WorkingDir: "{app}"

[Registry]
Root: HKCU; Subkey: "Software\Tsuzuki\Setup"; ValueType: string; ValueName: "Version"; ValueData: "{#AppVersion}"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Tsuzuki\Setup"; ValueType: string; ValueName: "InstallDir"; ValueData: "{app}"; Flags: uninsdeletevalue

[Run]
Filename: "{app}\tsuzuki.exe"; Description: "{cm:Launch}"; Flags: nowait postinstall skipifsilent

[Code]
const
  SetupKey = 'Software\Tsuzuki\Setup';
  StartupKey = 'Software\Microsoft\Windows\CurrentVersion\Run';
  AppMutexName = 'Local\Tsuzuki.SingleInstance';
  WebViewKey = 'Software\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}';

var
  BootstrapperExtracted: Boolean;
  ReplacingFiles, InstallSucceeded: Boolean;
  PreviousVersion, PreviousDir, BackupFile: String;

function InitializeSetup(): Boolean;
var
  Installed, Requested: Int64;
begin
  Result := False;
  if IsAdminInstallMode or IsAdmin then begin
    MsgBox(CustomMessage('Elevated'), mbError, MB_OK);
    exit;
  end;
  if RegQueryStringValue(HKCU, SetupKey, 'Version', PreviousVersion) and
     StrToVersion(PreviousVersion, Installed) and
     StrToVersion('{#AppVersion}', Requested) and
     (ComparePackedVersion(Installed, Requested) > 0) then begin
    MsgBox(CustomMessage('Downgrade'), mbError, MB_OK);
    exit;
  end;
  Result := True;
end;

procedure InitializeWizard;
begin
  if PreviousVersion <> '' then begin
    PreviousDir := WizardDirValue;
    if RegQueryStringValue(HKCU, SetupKey, 'InstallDir', PreviousDir) then
      WizardForm.DirEdit.Text := PreviousDir;
    WizardForm.DirEdit.ReadOnly := True;
    WizardForm.DirBrowseButton.Enabled := False;
  end;
end;

function WebViewVersionPresent(Root: Integer): Boolean;
var
  VersionText: String;
  Version: Int64;
begin
  Result := RegQueryStringValue(Root, WebViewKey, 'pv', VersionText) and
            StrToVersion(VersionText, Version) and (Version > 0);
end;

function HasWebView: Boolean;
begin
  Result := WebViewVersionPresent(HKCU) or WebViewVersionPresent(HKLM32);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  ExitCode: Integer;
begin
  Result := '';
  if CheckForMutexes(AppMutexName) then begin
    Result := CustomMessage('Running');
    exit;
  end;
  if not HasWebView then begin
    if not BootstrapperExtracted then begin
      ExtractTemporaryFile('webview2-bootstrapper.exe');
      BootstrapperExtracted := True;
    end;
    if not Exec(ExpandConstant('{tmp}\webview2-bootstrapper.exe'), '/silent /install', '',
                SW_HIDE, ewWaitUntilTerminated, ExitCode) or not HasWebView then begin
      Result := CustomMessage('RuntimeError');
      exit;
    end;
  end;
  if FileExists(ExpandConstant('{app}\tsuzuki.exe')) then begin
    BackupFile := ExpandConstant('{tmp}\tsuzuki-previous.exe');
    if not CopyFile(ExpandConstant('{app}\tsuzuki.exe'), BackupFile, False) then
      Result := CustomMessage('BackupError');
  end;
end;

procedure CurStepChanged(Step: TSetupStep);
begin
  if Step = ssInstall then begin
    // Recheck after dependencies were installed, before touching the application files.
    if CheckForMutexes(AppMutexName) then
      RaiseException(CustomMessage('Running'));
    ReplacingFiles := True;
  end;
  if Step = ssPostInstall then
    InstallSucceeded := True;
end;

procedure DeinitializeSetup;
begin
  if ReplacingFiles and not InstallSucceeded then begin
    if BackupFile <> '' then begin
      if not CopyFile(BackupFile, ExpandConstant('{app}\tsuzuki.exe'), False) then
        Log('Failed to restore the previous executable');
    end else begin
      DeleteFile(ExpandConstant('{app}\tsuzuki.exe'));
      DeleteFile(ExpandConstant('{userprograms}\Tsuzuki.lnk'));
    end;
    if PreviousVersion <> '' then
      RegWriteStringValue(HKCU, SetupKey, 'Version', PreviousVersion)
    else
      RegDeleteValue(HKCU, SetupKey, 'Version');
  end;
end;

function InitializeUninstall(): Boolean;
begin
  Result := not CheckForMutexes(AppMutexName);
  if not Result then
    MsgBox(CustomMessage('Running'), mbError, MB_OK);
end;

procedure CurUninstallStepChanged(Step: TUninstallStep);
var
  Command: String;
begin
  if (Step = usPostUninstall) and
     RegQueryStringValue(HKCU, StartupKey, 'Tsuzuki', Command) and
     (CompareText(Command, '"' + ExpandConstant('{app}\tsuzuki.exe') + '"') = 0) then
    RegDeleteValue(HKCU, StartupKey, 'Tsuzuki');
end;
