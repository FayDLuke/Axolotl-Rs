<?php
// Optional differential test using the original LGPL NetherNet 0.4.0 PHP classes.
declare(strict_types=1);
use pocketmine\nethernet\identity\AssertionIdentityVerifier;
use pocketmine\nethernet\identity\SelfSignedIdentityProvider;
use pocketmine\nethernet\identity\SelfSignedTokenVerifier;
use pocketmine\nethernet\identity\ServerIdentity;
use pocketmine\nethernet\sdp\SessionDescription;
use pocketmine\nethernet\signaling\lan\packet\DiscoveryCipher;
use pocketmine\nethernet\info\{GameType,ServerInfo,ServerInfoCodec};

spl_autoload_register(static function(string $class): void {
    $relative = substr($class, strlen('pocketmine\\nethernet\\'));
    require getenv('NETHERNET_PHP_SRC') . '/' . str_replace('\\', '/', $relative) . '.php';
});
$input = stream_get_contents(STDIN);
switch ($argv[1]) {
    case 'sign':
        $offer = SessionDescription::parse($input);
        $offer->validate();
        $identity = new SelfSignedIdentityProvider(ServerIdentity::generate(), 'test');
        echo $offer->withIdentity($identity->issue($offer->getFingerprint())->encode())->toString();
        break;
    case 'verify':
        $answer = SessionDescription::parse($input);
        $answer->validate();
        $verifier = new AssertionIdentityVerifier(false, new SelfSignedTokenVerifier());
        $verifier->verify($answer->getIdentity(), $answer->getFingerprint());
        echo 'ok';
        break;
    case 'status':
        $info = new ServerInfo('Axolotl-PM Server', 2259, '1.26.70', 'Axolotl-PM',
            GameType::SURVIVAL, 0, 20, false, false, true, false, $input);
        echo ServerInfoCodec::encodeJson($info);
        break;
    case 'seal':
        echo DiscoveryCipher::seal($input);
        break;
    default:
        throw new InvalidArgumentException('Unknown test operation');
}
