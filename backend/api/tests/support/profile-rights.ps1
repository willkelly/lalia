# Shared by profiles_test.dart and profile.rs. Only the test creates Local.
# Read just the DACL. No account names or translations, even in diagnostics.
$ErrorActionPreference = 'Stop'
$access = [Security.AccessControl.AccessControlSections]::Access
$local = $env:LALIA_TEST_LOCAL
if (!$local) { throw 'Missing disposable local folder' }

function InheritedOnly($acl, $folder) {
    # Owner Rights, SYSTEM and the built-in Administrators group.
    $expected = @('S-1-3-4', 'S-1-5-18', 'S-1-5-32-544')
    $flags = [Security.AccessControl.InheritanceFlags]::None
    if ($folder) { $flags = [Security.AccessControl.InheritanceFlags]'ContainerInherit, ObjectInherit' }
    if ($acl.AreAccessRulesProtected) { return $false }
    foreach ($rule in $acl.GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier])) {
        $id = $rule.IdentityReference.Value
        if (!$rule.IsInherited -or $id -notin $expected -or
            $rule.AccessControlType -ne 'Allow' -or $rule.FileSystemRights -ne 'FullControl' -or
            $rule.InheritanceFlags -ne $flags -or $rule.PropagationFlags -ne 'None') {
            return $false
        }
        $expected = @($expected -ne $id)
    }
    return $expected.Count -eq 0
}

if ($env:LALIA_TEST_ENTRIES -eq 'create') {
    # Exercise the negative case in memory only: an extra read grant to Everyone.
    $file = [Security.AccessControl.FileSecurity]::new()
    $rules = 'D:AI(A;ID;FA;;;OW)(A;ID;FA;;;SY)(A;ID;FA;;;BA)'
    $file.SetSecurityDescriptorSddlForm($rules, $access)
    if (!(InheritedOnly $file $false)) { throw 'Rejected a private file' }
    $file.SetSecurityDescriptorSddlForm($rules + '(A;ID;FR;;;WD)', $access)
    if (InheritedOnly $file $false) { throw 'Accepted a shared file' }

    $acl = [Security.AccessControl.DirectorySecurity]::new()
    $acl.SetSecurityDescriptorSddlForm('D:PAI(A;OICI;FA;;;OW)(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)', $access)
    if (Test-Path -LiteralPath $local) { throw 'Local already exists' }
    [void][IO.Directory]::CreateDirectory($local, $acl)
} else {
    if (!$env:LALIA_TEST_ENTRIES) { throw 'No access rules checked' }
    foreach ($name in $env:LALIA_TEST_ENTRIES.Split(';')) {
        $item = Get-Item -LiteralPath (Join-Path $local $name) -Force
        $acl = $item.GetAccessControl($access)
        if (!(InheritedOnly $acl $item.PSIsContainer)) {
            throw ('Unexpected access rules on ' + $name)
        }
    }
}
