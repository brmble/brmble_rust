; Makes Brmble-Setup.exe from the unpacked zip of a release, with Inno Setup 7. Only the workflow for releases does this:
;
;   ISCC /DSource=FOLDER_OF_THE_ZIP /OFOLDER_FOR_THE_RESULT Brmble-Setup.iss
;
; Everything is for one user and needs no administrator, so that Brmble can go on to update itself in its folder. See
; crates/brmble-update/src/swap.rs for what that leaves there.
;
; The old Brmble owns %AppData%\Brmble, %LocalAppData%\Brmble, and "Brmble.lnk" in the start menu and on the desktop.
; **Nothing here may ever have one of these names.**

; What people see: in the start menu, on the desktop and in the settings of Windows. The folder has this name too.
#define Name "Brmble Voice"
; The folder with settings and secrets below %LocalAppData%. The program decides this, in src/files.rs.
#define Data "Brmble Voice"

[Setup]
; Another one here makes a second program for Windows, which never replaces the first.
AppId=BrmbleVoice
AppName={#Name}
; Without AppVersion the list of Windows shows no number. After the first update it would be wrong.
AppVerName={#Name}
AppPublisher=Brmble
AppPublisherURL=https://github.com/brmble/brmble_rust
DefaultDirName={userpf}\{#Name}
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
MinVersion=10.0
DisableDirPage=yes
DisableProgramGroupPage=yes
DisableReadyPage=yes
DisableFinishedPage=yes
; [Run] starts it.
RestartApplications=no
; Brmble would inherit this from Setup and could not follow a junction to its own data. It protects programs that may do
; more than their user, and this one may not.
RedirectionGuard=no
OutputBaseFilename=Brmble-Setup
SetupIconFile=..\assets\brmble.ico
UninstallDisplayIcon={app}\Brmble.exe
WizardStyle=modern dynamic
SolidCompression=yes

[Tasks]
Name: desktop; Description: "Put a shortcut on the desktop"; Flags: unchecked

[InstallDelete]
; What an update left. The next start would take texts from there and put them over the new ones.
Type: filesandordirs; Name: "{app}\Brmble update"; BeforeInstall: WaitUntilClosed

[Files]
Source: "{#Source}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs

[Icons]
Name: "{userprograms}\{#Name}"; Filename: "{app}\Brmble.exe"
Name: "{userdesktop}\{#Name}"; Filename: "{app}\Brmble.exe"; Tasks: desktop

[Run]
Filename: "{app}\Brmble.exe"; Flags: nowait skipifsilent

[UninstallDelete]
; An update can have brought files that this Setup does not know. Everything else goes by its name.
Type: filesandordirs; Name: "{app}\licences"
Type: filesandordirs; Name: "{app}\Brmble update"

[Messages]
WizardSelectTasks=Install {#Name}
SelectTasksDesc=Talk with others on a Mumble server.
SelectTasksLabel2=Click Install, and Brmble opens. It needs no administrator.
WizardPreparing=Brmble is open
PreparingDesc=It has to close before it can be replaced.
ApplicationsFound=Setup can close Brmble for you. If you are in a call, it ends. Brmble opens again after this.
CloseApplications=&Close Brmble
DontCloseApplications=I close it &myself

[Code]
const
  // In steps of 100 ms. A Brmble that closes can need 10 seconds to save everything.
  Patience = 110;

// By the same rule as in the program. Empty if Windows does not name the folder.
function DataFolder: String;
begin
  Result := GetEnv('LOCALAPPDATA');
  if Result <> '' then
    Result := AddBackslash(Result) + '{#Data}';
end;

// Whether nobody has this file open, or runs it.
function IsFree(const Path: String): Boolean;
var
  Opened: TFileStream;
begin
  Result := True;
  if FileExists(Path) then
    try
      Opened := TFileStream.Create(Path, fmOpenReadWrite or fmShareExclusive);
      Opened.Free;
    except
      Result := False;
    end;
end;

// Every copy holds the first file as long as it runs, also one from a zip in another folder. A copy that puts its new
// version in place holds the second one. The third is for a copy that has its data elsewhere.
function IsBrmbleClosed: Boolean;
begin
  Result := IsFree(DataFolder + '\lock') and IsFree(ExpandConstant('{app}\Brmble update\lock')) and
    IsFree(ExpandConstant('{app}\Brmble.exe'));
end;

procedure WaitUntilClosed;
var
  Left: Integer;
begin
  Left := Patience;
  while not IsBrmbleClosed and (Left > 0) do begin
    Sleep(100);
    Left := Left - 1;
  end;
end;

// Waits, and then asks for as long as the user wants. Never closes anything.
function IsClosedInTheEnd: Boolean;
begin
  repeat
    WaitUntilClosed;
    Result := IsBrmbleClosed;
  until Result or (SuppressibleMsgBox('Brmble is still open, or updates itself. Close it, and then click Retry.',
    mbError, MB_RETRYCANCEL, IDCANCEL) <> IDRETRY);
end;

// Lets Setup find every copy, and not only the one that it replaces.
procedure RegisterExtraCloseApplicationsResources;
begin
  RegisterExtraCloseApplicationsResource(DataFolder + '\lock');
end;

// The last moment at which Abort works: in a BeforeInstall it is only an error message, and Setup goes on. But what the user
// lets Setup close, it closes after this. So that is not asked here, and [InstallDelete] waits for it. If Brmble is open
// after that too, Setup says that it cannot replace the file, and takes back what it did.
procedure CurStepChanged(CurStep: TSetupStep);
var
  ClosesIt: Boolean;
begin
  if CurStep = ssInstall then begin
    ClosesIt := WizardForm.PreparingYesRadio.Visible and WizardForm.PreparingYesRadio.Checked;
    if not ClosesIt and not IsClosedInTheEnd then
      Abort;
  end;
end;

procedure CurPageChanged(CurPageID: Integer);
begin
  // Without the page "Ready to Install", Setup says "Next" here.
  if (CurPageID = wpSelectTasks) or (CurPageID = wpPreparing) then
    WizardForm.NextButton.Caption := SetupMessage(msgButtonInstall);
end;

function InitializeUninstall: Boolean;
begin
  Result := IsClosedInTheEnd;
end;

var
  RemovesData: Boolean;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usUninstall then begin
    if UninstallSilent then
      RemovesData := ExpandConstant('{param:REMOVEDATA|no}') = 'yes'
    else
      RemovesData := MsgBox('Do you also want to remove your servers, your settings and your account?' + #13#10#13#10 +
        'Servers then do not know you any more. You cannot undo this.', mbConfirmation,
        MB_YESNO or MB_DEFBUTTON2) = IDYES;
    // Somebody can have started Brmble while a question was open. Nothing is removed yet, and Abort works here.
    if not IsClosedInTheEnd then
      Abort;
  end;
  // A copy from a zip can still have started since then. If the user does not close it, its data stay.
  if (CurUninstallStep = usPostUninstall) and RemovesData and (DataFolder <> '') and IsClosedInTheEnd then
    DelTree(DataFolder, True, True, True);
end;
