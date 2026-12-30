; Installation par utilisateur : aucun droit administrateur demandé.
#define V "1.7.0"
[Setup]
AppId={{7C1E3B52-6A0D-4C55-9E57-C0F16A3A2B10}
AppName=configmam
AppVersion={#V}
AppVerName=configmam {#V}
VersionInfoVersion={#V}
DefaultDirName={autopf}\configmam
DisableProgramGroupPage=yes
DisableDirPage=auto
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17763
ChangesEnvironment=yes
OutputDir=..\dist
OutputBaseFilename=configmam-{#V}-setup
SetupIconFile=..\assets\configmam.ico
UninstallDisplayIcon={app}\configmam.exe
UninstallDisplayName=configmam
WizardStyle=modern
WizardImageFile=side-164.bmp,side-328.bmp
WizardSmallImageFile=small-55.bmp,small-110.bmp
Compression=lzma2/max
SolidCompression=yes

[Languages]
Name: "fr"; MessagesFile: "compiler:Languages\French.isl"

[Tasks]
Name: "bureau"; Description: "Créer un raccourci sur le Bureau"
Name: "chemin"; Description: "Pouvoir taper cscode dans un terminal"

[Files]
Source: "..\target\release\configmam.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\target\release\cscode.exe"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\configmam"; Filename: "{app}\configmam.exe"
Name: "{autodesktop}\configmam"; Filename: "{app}\configmam.exe"; Tasks: bureau

[Run]
Filename: "{app}\configmam.exe"; Description: "Ouvrir configmam"; Flags: nowait postinstall skipifsilent

[Registry]
Root: HKCU; Subkey: "Environment"; ValueType: expandsz; ValueName: "Path"; ValueData: "{olddata};{app}"; Tasks: chemin; Check: Absent
Root: HKCU; Subkey: "Software\configmam"; Flags: dontcreatekey uninsdeletekey
Root: HKCU; Subkey: "Software\Microsoft\DirectX\UserGpuPreferences"; ValueType: string; ValueName: "{app}\configmam.exe"; ValueData: "GpuPreference=1;"; Flags: createvalueifdoesntexist uninsdeletevalue

[Code]
{ Le dossier est-il déjà dans le chemin de l'utilisateur ? }
function Absent: Boolean;
var P: String;
begin
  if not RegQueryStringValue(HKCU, 'Environment', 'Path', P) then P := '';
  Result := Pos(';' + Uppercase(ExpandConstant('{app}')) + ';', ';' + Uppercase(P) + ';') = 0;
end;

{ À la désinstallation, ne retirer que notre dossier. }
procedure CurUninstallStepChanged(Step: TUninstallStep);
var P, A: String; I: Integer;
begin
  if Step <> usPostUninstall then exit;
  if not RegQueryStringValue(HKCU, 'Environment', 'Path', P) then exit;
  A := ExpandConstant('{app}');
  I := Pos(';' + Uppercase(A) + ';', ';' + Uppercase(P) + ';');
  if I = 0 then exit;
  P := ';' + P + ';';
  Delete(P, I, Length(A) + 1);
  P := Copy(P, 2, Length(P) - 2);
  RegWriteExpandStringValue(HKCU, 'Environment', 'Path', P);
end;
