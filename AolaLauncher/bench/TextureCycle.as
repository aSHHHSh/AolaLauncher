// 离线贴图复用样本。用 asc 编译，参数与 DesktopClock.as 相同，
// 将 -swf 后的内容改为 TextureCycle,640,320,25，并使用 TextureCycle.as。
// 保持 1 倍速。每秒切换一组，离屏 3 秒后重用。18.5 秒后退出。
// 设置 RUST_LOG=warn,avm_trace=info,aola_memory=info 以查看回收事件。
package {
    import flash.display.Bitmap;
    import flash.display.BitmapData;
    import flash.display.MovieClip;
    import flash.events.Event;
    import flash.system.fscommand;
    import flash.utils.getTimer;

    public class TextureCycle extends MovieClip {
        private var pages:Array = [];
        private var views:Array = [];
        private var frame:int = 0;
        private var start:int;

        public function TextureCycle() {
            for (var i:int = 0; i < 32; i++) {
                var image:BitmapData = new BitmapData(768, 768, false, 0x234563 + i * 0x50303);
                pages.push(image);
                if (i < 8) {
                    var bitmap:Bitmap = new Bitmap(image);
                    bitmap.width = bitmap.height = 152;
                    bitmap.x = 160 * (i % 4);
                    bitmap.y = 160 * int(i / 4);
                    views.push(bitmap);
                    addChild(bitmap);
                }
            }
            start = getTimer();
            trace("TEXTURE_START " + start);
            addEventListener(Event.ENTER_FRAME, step);
        }

        private function step(e:Event):void {
            frame++;
            if (frame % 25 == 0) {
                var page:int = int(frame / 25) % 4;
                for (var i:int = 0; i < 8; i++) {
                    views[i].bitmapData = pages[page * 8 + i];
                }
                trace("TEXTURE_SWAP " + frame + " " + (getTimer() - start));
            }
            views[0].x = Math.abs(frame % 16 - 8);
            if (getTimer() - start >= 18500) {
                trace("TEXTURE_END " + frame + " " + (getTimer() - start));
                fscommand("quit");
            }
        }
    }
}
