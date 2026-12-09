; Instalador de OrganiCursos para Windows (Inno Setup 6.3 o posterior).
; Lo genera scripts\build-windows-release.ps1, que le pasa:
;   /DAppVersion=0.2.0 /DArch=x86_64 /DArchLabel=x64 /DStageDir=... /DOutputDir=... /DRepoRoot=...
;
; Se instala por usuario, sin pedir permisos de administrador (se puede elegir "para todos").
; Desinstalar no borra la biblioteca ni el progreso del usuario.

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif
#ifndef Arch
  #define Arch "x86_64"
#endif
#ifndef ArchLabel
  #define ArchLabel "x64"
#endif
#ifndef RepoRoot
  #define RepoRoot "..\.."
#endif
#ifndef StageDir
  #define StageDir RepoRoot + "\target\windows-package\OrganiCursos"
#endif
#ifndef OutputDir
  #define OutputDir RepoRoot + "\ENTREGA"
#endif

[Setup]
AppId={{22975D4B-E6A9-4FB5-BCDF-D36E951E3541}
AppName=OrganiCursos
AppVersion={#AppVersion}
AppVerName=OrganiCursos {#AppVersion}
AppPublisher=Zolvek
AppPublisherURL=https://zolvek-mx.web.app
AppSupportURL=https://zolvek-mx.web.app
AppUpdatesURL=https://github.com/f-lopez-velazquez/organicursos/releases
VersionInfoVersion={#AppVersion}
DefaultDirName={autopf}\OrganiCursos
DisableProgramGroupPage=yes
DisableDirPage=auto
DisableReadyPage=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
OutputDir={#OutputDir}
OutputBaseFilename=OrganiCursos-{#AppVersion}-Windows-{#ArchLabel}-Setup
SetupIconFile={#RepoRoot}\assets\icons\icon.ico
UninstallDisplayIcon={app}\OrganiCursos.exe
UninstallDisplayName=OrganiCursos
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes
MinVersion=10.0
CloseApplications=yes
RestartApplications=no
#if Arch == "aarch64"
ArchitecturesAllowed=arm64
ArchitecturesInstallIn64BitMode=arm64
#else
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
#endif

[Languages]
Name: "es"; MessagesFile: "compiler:Languages\Spanish.isl"
Name: "en"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"

[Files]
Source: "{#StageDir}\OrganiCursos.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\bin\*"; DestDir: "{app}\bin"; Flags: ignoreversion recursesubdirs createallsubdirs
Source: "{#StageDir}\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\*.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\*.txt"; DestDir: "{app}"; Flags: ignoreversion

[InstallDelete]
; Restos de una versión anterior de FFmpeg: se reemplaza completo.
Type: filesandordirs; Name: "{app}\bin"

[Icons]
Name: "{autoprograms}\OrganiCursos"; Filename: "{app}\OrganiCursos.exe"
Name: "{autodesktop}\OrganiCursos"; Filename: "{app}\OrganiCursos.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\OrganiCursos.exe"; Description: "{cm:LaunchProgram,OrganiCursos}"; Flags: nowait postinstall skipifsilent
