# Makes a settings folder as the existing C# client leaves it behind, with new keys for a test.
# usage: pwsh -File old-settings.ps1 FOLDER PASSWORD CHANNEL_PASSWORD
#
# The encryption is that of Encrypt in src/Brmble.Client/Services/Security/SecurePasswordStorage.cs,
# the JSON that of AppConfigService.cs. Prints the thumbprints of the certificates of both profiles.
param(
    [Parameter(Mandatory)] [string] $Folder,
    [Parameter(Mandatory)] [string] $Password,
    [Parameter(Mandatory)] [string] $ChannelPassword
)
$ErrorActionPreference = 'Stop'

function Protect-Text([string] $Text) {
    $plain = [Text.Encoding]::UTF8.GetBytes($Text)
    $payload = [byte[]] ([Security.Cryptography.SHA256]::HashData($plain) + $plain)
    $entropy = [Text.Encoding]::UTF8.GetBytes('Brmble.SecureStorage.v1')
    $encrypted = [Security.Cryptography.ProtectedData]::Protect(
        $payload, $entropy, [Security.Cryptography.DataProtectionScope]::CurrentUser)
    'DPAPI:v1:' + [Convert]::ToBase64String($encrypted)
}

$certificates = New-Item -ItemType Directory (Join-Path $Folder 'certs')
$anna = '6f0f2b1e-5a43-4c39-9a43-0c5b0c5d8a01'
$ben = '6f0f2b1e-5a43-4c39-9a43-0c5b0c5d8a02'
foreach ($name in "Anna_K_$anna", $ben) {
    & (Join-Path $PSScriptRoot 'old-client.ps1') $certificates
    Rename-Item (Join-Path $certificates 'identity.pfx') "$name.pfx"
}

$settings = [ordered]@{
    servers = @(
        [ordered]@{
            id = 's1'; label = 'Home'; apiUrl = $null; host = ' Voice.Example '; port = 64738
            password = (Protect-Text $Password); registered = $true; registeredName = 'AnnaRegistered'
            defaultProfileId = $null
        }
        [ordered]@{
            id = 's2'; label = 'Work'; apiUrl = 'https://brmble.example'; host = $null; port = $null
            password = ''; registered = $true; registeredName = 'AnnaRegistered'; defaultProfileId = $ben
        }
    )
    settings = [ordered]@{ audio = [ordered]@{ inputDevice = 'default' } }
    window = $null
    lastConnectedServerId = 's1'
    profiles = @([ordered]@{ id = $anna; name = 'Anna K' }, [ordered]@{ id = $ben; name = 'Ben' })
    activeProfileId = $anna
    profileRegistrations = [ordered]@{}
    channelPasswords = @(
        [ordered]@{
            serverKey = 'voice.example:64738'; channelId = 7; channelName = 'Team'
            password = (Protect-Text $ChannelPassword)
        }
    )
}
$options = [Text.Json.JsonSerializerOptions]::new()
$options.WriteIndented = $true
$json = [Text.Json.JsonSerializer]::Serialize($settings, $settings.GetType(), $options)
[IO.File]::WriteAllText((Join-Path $Folder 'config.json'), $json)
